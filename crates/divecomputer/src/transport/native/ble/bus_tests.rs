//! Real private D-Bus traffic against a synthetic `BlueZ` GATT service.
//! No Bluetooth adapter or dive-device hardware is exercised.
// D-Bus instance methods must retain self even for constant mock properties.
#![allow(clippy::unwrap_used, clippy::unused_self)]
use super::*;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};
use zbus::{ObjectPath, connection::Builder};
const DEVICE_PATH: &str = "/org/bluez/hci0/dev_00_01_02_03_04_05";
const SERVICE_PATH: &str = "/org/bluez/hci0/dev_00_01_02_03_04_05/service1";
const CHAR_PATH: &str = "/org/bluez/hci0/dev_00_01_02_03_04_05/service1/char1";
const SERVICE_UUID: &str = "00000000-0000-4000-8000-000000000001";
// A private bus allowing everything, so the test needs no distribution session config.
const BUS_CONFIG: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;
struct Bus(Child, std::path::PathBuf);
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_file(&self.1);
    }
}
struct DeviceMock(Arc<AtomicBool>);
#[zbus::interface(name = "org.bluez.Device1")]
impl DeviceMock {
    fn connect(&self) {
        self.0.store(true, Ordering::Release);
    }
    fn disconnect(&self) {
        self.0.store(false, Ordering::Release);
    }
    #[zbus(property)]
    fn connected(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    #[zbus(property)]
    fn services_resolved(&self) -> bool {
        true
    }
}
struct ServiceMock;
#[zbus::interface(name = "org.bluez.GattService1")]
impl ServiceMock {
    #[zbus(property)]
    fn device(&self) -> ObjectPath<'static> {
        ObjectPath::try_from(DEVICE_PATH).unwrap()
    }
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        SERVICE_UUID
    }
}
struct CharacteristicMock {
    subscribed: Arc<AtomicBool>,
}
#[zbus::interface(name = "org.bluez.GattCharacteristic1")]
impl CharacteristicMock {
    #[zbus(property)]
    fn service(&self) -> ObjectPath<'static> {
        ObjectPath::try_from(SERVICE_PATH).unwrap()
    }
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &'static str {
        "00000000-0000-0000-0000-000000000002"
    }
    #[zbus(property)]
    fn flags(&self) -> Vec<&str> {
        vec!["write", "write-without-response", "notify"]
    }
    fn start_notify(&self) {
        self.subscribed.store(true, Ordering::Release);
    }
    fn stop_notify(&self) {
        self.subscribed.store(false, Ordering::Release);
    }
    async fn write_value(
        &self,
        bytes: Vec<u8>,
        options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] connection: &Connection,
    ) -> zbus::fdo::Result<()> {
        if !self.subscribed.load(Ordering::Acquire)
            || options
                .get("type")
                .and_then(|value| <&str>::try_from(value).ok())
                != Some(if bytes == b"control" {
                    "command"
                } else {
                    "request"
                })
        {
            return Err(zbus::fdo::Error::Failed(
                "subscribe before acknowledged writes".into(),
            ));
        }
        emit(connection, bytes)
            .await
            .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))
    }
}
async fn emit(connection: &Connection, bytes: Vec<u8>) -> zbus::Result<()> {
    let changed: HashMap<&str, Variant<'_>> = HashMap::from([("Value", Variant::from(bytes))]);
    connection
        .emit_signal(
            None::<&str>,
            CHAR_PATH,
            PROPERTIES,
            "PropertiesChanged",
            &(CHARACTERISTIC, changed, Vec::<String>::new()),
        )
        .await
}
#[test]
fn actual_bus_discovery_subscription_packets_and_disconnect()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let config = std::env::temp_dir().join(format!("divecomputer-bus-{}.conf", std::process::id()));
    std::fs::write(&config, BUS_CONFIG)?;
    let mut child = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("missing bus stdout")?;
    let _bus = Bus(child, config);
    let mut address = String::new();
    BufReader::new(stdout).read_line(&mut address)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let connected = Arc::new(AtomicBool::new(false));
        let subscribed = Arc::new(AtomicBool::new(false));
        let server = Builder::address(address.trim())
            .name("org.bluez")
            .serve_at("/", zbus::fdo::ObjectManager)
            .serve_at(DEVICE_PATH, DeviceMock(Arc::clone(&connected)))
            .serve_at(SERVICE_PATH, ServiceMock)
            .serve_at(
                CHAR_PATH,
                CharacteristicMock {
                    subscribed: Arc::clone(&subscribed),
                },
            )
            .build()
            .await?;
        let client = Builder::address(address.trim()).build().await?;
        let mut link = NativeBle::connect_on(
            client.clone(),
            DEVICE_PATH.into(),
            Some(Uuid::parse_str(SERVICE_UUID)?),
            BleWriteMode::PreferResponse,
            20,
            Duration::from_secs(2),
        )
        .await?;
        assert!(connected.load(Ordering::Acquire));
        assert!(subscribed.load(Ordering::Acquire));
        assert_eq!(link.max_packet_len(), 20);
        assert!(link.send_without_response(&[]).await.is_err());
        assert!(link.send_without_response(&[0; 21]).await.is_err());
        link.send_without_response(b"control").await?;
        assert_eq!(link.receive(Duration::from_secs(2)).await?, b"control");
        link.send(b"request").await?;
        assert_eq!(link.receive(Duration::from_secs(2)).await?, b"request");
        {
            let mut receive = core::pin::pin!(link.receive(Duration::from_secs(2)));
            assert!(
                receive
                    .as_mut()
                    .poll(&mut core::task::Context::from_waker(
                        core::task::Waker::noop()
                    ))
                    .is_pending()
            );
        }
        emit(&server, vec![1, 2, 3]).await?;
        assert_eq!(link.receive(Duration::from_secs(2)).await?, vec![1, 2, 3]);
        assert!(link.send(&[0; 21]).await.is_err());
        assert!(matches!(
            link.receive(Duration::from_millis(1)).await,
            Err(Error::Timeout)
        ));
        link.close().await?;
        assert!(!connected.load(Ordering::Acquire));
        assert!(!subscribed.load(Ordering::Acquire));
        exercise_exact(client.clone()).await?;
        exercise_pair(&server, client.clone(), &connected).await?;
        // A missing requested service fails after connect and schedules disconnect.
        assert!(
            NativeBle::connect_on(
                client,
                DEVICE_PATH.into(),
                Some(Uuid::nil()),
                BleWriteMode::PreferResponse,
                20,
                Duration::from_secs(2)
            )
            .await
            .is_err()
        );
        tokio::time::timeout(Duration::from_secs(2), async {
            while connected.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })
}

async fn exercise_exact(client: Connection) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let endpoints = BleUartCharacteristics::new(
        Uuid::parse_str(SERVICE_UUID)?,
        Uuid::from_u128(2),
        Uuid::from_u128(2),
    );
    let mut exact = NativeBle::connect_selected_on(
        client,
        DEVICE_PATH.into(),
        Some(endpoints.service),
        BleWriteMode::PreferResponse,
        20,
        Duration::from_secs(2),
        Some(endpoints),
    )
    .await?;
    exact.send(b"exact").await?;
    assert_eq!(exact.receive(Duration::from_secs(2)).await?, b"exact");
    exact.close().await?;
    Ok(())
}

#[derive(Default)]
struct PairState {
    events: std::sync::Mutex<Vec<String>>,
    fail_data: AtomicBool,
    fail_stop: AtomicBool,
    initial_packets: AtomicBool,
}
struct PairCharacteristic {
    state: Arc<PairState>,
    path: &'static str,
    uuid: &'static str,
    role: &'static str,
}
#[zbus::interface(name = "org.bluez.GattCharacteristic1")]
impl PairCharacteristic {
    #[zbus(property)]
    fn service(&self) -> ObjectPath<'static> {
        ObjectPath::try_from(SERVICE_PATH).unwrap()
    }
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        self.uuid
    }
    #[zbus(property)]
    fn flags(&self) -> Vec<&str> {
        vec![
            if self.role == "credit" {
                "write"
            } else {
                "write-without-response"
            },
            "notify",
        ]
    }
    async fn start_notify(
        &self,
        #[zbus(connection)] connection: &Connection,
    ) -> zbus::fdo::Result<()> {
        {
            let mut events = self.state.events.lock().unwrap();
            if self.role == "data" && !events.iter().any(|e| e == "start credit") {
                return Err(zbus::fdo::Error::Failed(
                    "credits must subscribe first".into(),
                ));
            }
            events.push(format!("start {}", self.role));
        }
        if self.role == "data" && self.state.fail_data.load(Ordering::Acquire) {
            return Err(zbus::fdo::Error::Failed("data subscription failed".into()));
        }
        if self.role == "data" && self.state.initial_packets.load(Ordering::Acquire) {
            for value in 1..=64u8 {
                let path = if value % 2 == 1 {
                    "/org/bluez/hci0/dev_00_01_02_03_04_05/service1/char5"
                } else {
                    "/org/bluez/hci0/dev_00_01_02_03_04_05/service1/char4"
                };
                emit_at(connection, path, vec![value])
                    .await
                    .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
            }
        }
        Ok(())
    }
    fn stop_notify(&self) -> zbus::fdo::Result<()> {
        self.state
            .events
            .lock()
            .unwrap()
            .push(format!("stop {}", self.role));
        if self.role == "credit" && self.state.fail_stop.load(Ordering::Acquire) {
            return Err(zbus::fdo::Error::Failed("credit stop failed".into()));
        }
        Ok(())
    }
    async fn write_value(
        &self,
        bytes: Vec<u8>,
        options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] connection: &Connection,
    ) -> zbus::fdo::Result<()> {
        let expected = if self.role == "credit" {
            "request"
        } else {
            "command"
        };
        if options.get("type").and_then(|v| <&str>::try_from(v).ok()) != Some(expected) {
            return Err(zbus::fdo::Error::Failed(
                "incorrect channel write mode".into(),
            ));
        }
        let changed: HashMap<&str, Variant<'_>> = HashMap::from([("Value", Variant::from(bytes))]);
        connection
            .emit_signal(
                None::<&str>,
                self.path,
                PROPERTIES,
                "PropertiesChanged",
                &(CHARACTERISTIC, changed, Vec::<String>::new()),
            )
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))
    }
}
async fn exercise_pair(
    server: &Connection,
    client: Connection,
    connected: &AtomicBool,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let state = Arc::new(PairState::default());
    install_pair(server, &state).await?;
    let config = |id, mode, limit| {
        BleChannelConfig::new(
            BleUartCharacteristics::new(
                Uuid::parse_str(SERVICE_UUID).unwrap(),
                Uuid::from_u128(id),
                Uuid::from_u128(id),
            ),
            mode,
            limit,
        )
    };
    let first = config(4, BleWriteMode::RequireResponse, 1);
    let second = config(5, BleWriteMode::WithoutResponse, 20);
    let mut link = NativeBle::connect_channels_on(
        client.clone(),
        DEVICE_PATH.into(),
        first,
        second,
        Duration::from_secs(2),
    )
    .await?;
    assert_eq!(
        *state.events.lock().unwrap(),
        ["start credit", "start data"]
    );
    {
        let (credits, data) = link.channels()?;
        // Both notifications remain available after abandoning a pending dual read.
        {
            let mut receive = core::pin::pin!(credits.receive(Duration::from_secs(2)));
            assert!(
                receive
                    .as_mut()
                    .poll(&mut core::task::Context::from_waker(
                        core::task::Waker::noop()
                    ))
                    .is_pending()
            );
        }
        assert!(credits.send_without_response(&[2]).await.is_err());
        credits.send(&[2]).await?;
        data.send_without_response(b"control").await?;
        assert_eq!(data.receive(Duration::from_secs(2)).await?, b"control");
        data.send(b"profile").await?;
        assert_eq!(credits.receive(Duration::from_secs(2)).await?, [2]);
        assert_eq!(data.receive(Duration::from_secs(2)).await?, b"profile");
    }
    // Even a credit unsubscribe failure must stop data and disconnect.
    state.fail_stop.store(true, Ordering::Release);
    assert!(link.close().await.is_err());
    assert!(!connected.load(Ordering::Acquire));
    assert!(link.channels().is_err());
    assert!(matches!(link.send(&[1]).await, Err(Error::Disconnected)));
    assert!(
        state
            .events
            .lock()
            .unwrap()
            .ends_with(&["stop credit".into(), "stop data".into()])
    );
    state.fail_stop.store(false, Ordering::Release);
    state.fail_data.store(true, Ordering::Release);
    state.events.lock().unwrap().clear();
    assert!(
        NativeBle::connect_channels_on(
            client.clone(),
            DEVICE_PATH.into(),
            first,
            second,
            Duration::from_secs(2)
        )
        .await
        .is_err()
    );
    assert!(!connected.load(Ordering::Acquire));
    assert!(
        state
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e == "stop credit")
    );
    assert!(
        state
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e == "stop data")
    );
    state.fail_data.store(false, Ordering::Release);
    state.initial_packets.store(true, Ordering::Release);
    exercise_auxiliary(server, client, connected, &state, first, second).await?;
    Ok(())
}

async fn install_pair(server: &Connection, state: &Arc<PairState>) -> zbus::Result<()> {
    for (path, uuid, role) in [
        (
            "/org/bluez/hci0/dev_00_01_02_03_04_05/service1/char4",
            "00000000-0000-0000-0000-000000000004",
            "credit",
        ),
        (
            "/org/bluez/hci0/dev_00_01_02_03_04_05/service1/char5",
            "00000000-0000-0000-0000-000000000005",
            "data",
        ),
    ] {
        server
            .object_server()
            .at(
                path,
                PairCharacteristic {
                    state: Arc::clone(state),
                    path,
                    uuid,
                    role,
                },
            )
            .await?;
    }
    Ok(())
}

async fn emit_at(connection: &Connection, path: &str, bytes: Vec<u8>) -> zbus::Result<()> {
    let changed: HashMap<&str, Variant<'_>> = HashMap::from([("Value", Variant::from(bytes))]);
    connection
        .emit_signal(
            None::<&str>,
            path,
            PROPERTIES,
            "PropertiesChanged",
            &(CHARACTERISTIC, changed, Vec::<String>::new()),
        )
        .await
}
async fn exercise_auxiliary(
    server: &Connection,
    client: Connection,
    connected: &AtomicBool,
    state: &Arc<PairState>,
    mut data: BleChannelConfig,
    mut control: BleChannelConfig,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    use crate::transport::AuxiliaryPacketLink;
    state.events.lock().unwrap().clear();
    data.write_limit = 20;
    control.write_limit = 1;
    let mut link = NativeBle::connect_auxiliary_on(
        client,
        DEVICE_PATH.into(),
        data,
        control,
        Duration::from_secs(2),
    )
    .await?;
    assert!(link.channels().is_err());
    // Alternating channels emitted more than 16 packets before setup returned.
    for value in 1..=64u8 {
        assert_eq!(link.receive(Duration::from_secs(2)).await?, [value]);
    }
    {
        let mut future = core::pin::pin!(link.receive(Duration::from_secs(2)));
        assert!(
            future
                .as_mut()
                .poll(&mut core::task::Context::from_waker(
                    core::task::Waker::noop()
                ))
                .is_pending()
        );
    }
    link.send_auxiliary(&[3]).await?;
    link.send(&[4, 5]).await?;
    assert_eq!(link.receive(Duration::from_secs(2)).await?, [3]);
    assert_eq!(link.receive(Duration::from_secs(2)).await?, [4, 5]);
    assert!(link.send_auxiliary(&[0; 2]).await.is_err());
    emit_at(
        server,
        "/org/bluez/hci0/dev_00_01_02_03_04_05/service1/char5",
        Vec::new(),
    )
    .await?;
    assert!(link.receive(Duration::from_secs(2)).await.is_err());
    assert!(link.send(&[1]).await.is_err());
    link.close().await?;
    assert!(!connected.load(Ordering::Acquire));
    Ok(())
}
