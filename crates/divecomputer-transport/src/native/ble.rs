//! Linux BLE UART carriage through `BlueZ`'s D-Bus GATT API, without libdbus.
use core::{future::Future, time::Duration};
use divecomputer_core::{Error, Result, transport::PacketLink};
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{sync::mpsc, task::JoinHandle};
use uuid::Uuid;
use zbus::{
    Connection, Proxy,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const DEVICE: &str = "org.bluez.Device1";
const SERVICE: &str = "org.bluez.GattService1";
const CHARACTERISTIC: &str = "org.bluez.GattCharacteristic1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

/// One `BlueZ` device in the OS object cache. Pairing is controlled by the OS.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct BleDeviceInfo {
    /// Exact `BlueZ` object path, used to connect without relying on a device name.
    pub path: String,
    /// Advertised or cached device name, when supplied by `BlueZ`.
    pub name: Option<String>,
}
/// GATT write policy for a selected UART carriage.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub enum BleWriteMode {
    /// Prefer acknowledged writes; allow unacknowledged writes when that is all the characteristic supports.
    #[default]
    PreferResponse,
    /// Require writes without response, for protocols that specify this behavior.
    WithoutResponse,
}
#[derive(Clone, Debug)]
struct Characteristic {
    path: String,
    flags: Vec<String>,
}
impl Characteristic {
    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|item| item == flag)
    }
}
struct Roles {
    write: String,
    notify: String,
    command: bool,
}
/// Native Linux BLE UART link with property-based GATT role discovery.
/// Requires a Tokio runtime with time and I/O enabled and the OS `BlueZ` service.
/// The backend uses pure Rust D-Bus and does not link libdbus. A unique writable
/// and notifying characteristic must exist within exactly one candidate service.
/// Canceled reads retain notifications. Failed or canceled writes require reconnecting.
/// Await close to stop notifications and disconnect; drop schedules best-effort cleanup.
pub struct NativeBle {
    device: Proxy<'static>,
    write: Proxy<'static>,
    notify: Proxy<'static>,
    incoming: mpsc::Receiver<Vec<u8>>,
    overflow: Arc<AtomicBool>,
    listener: JoinHandle<()>,
    write_limit: usize,
    command: bool,
    timeout: Duration,
    poisoned: bool,
    closed: bool,
}
impl NativeBle {
    /// Lists devices in `BlueZ`'s current OS cache. This does not start scanning.
    /// Hosts may discover or pair devices through the system Bluetooth UI.
    ///
    /// # Errors
    /// Missing system bus, unavailable `BlueZ` or invalid object properties.
    pub async fn devices() -> Result<Vec<BleDeviceInfo>> {
        let connection = Connection::system()
            .await
            .map_err(|error| bus_error(&error))?;
        let objects = objects(&connection).await?;
        let mut devices = Vec::new();
        for (path, interfaces) in objects {
            if let Some(properties) = interfaces.get(DEVICE) {
                let name = properties
                    .get("Name")
                    .and_then(|value| <&str>::try_from(value).ok())
                    .map(str::to_owned);
                devices.push(BleDeviceInfo {
                    path: path.to_string(),
                    name,
                });
            }
        }
        devices.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(devices)
    }
    /// Connects an unconnected OS device, resolves services and subscribes before returning.
    /// `service` optionally restricts discovery to a known service UUID. With no UUID,
    /// exactly one service must have unambiguous UART roles. No UUID is guessed.
    /// `write_limit` is a host-selected payload limit from 1 to 512 bytes, not a
    /// claimed negotiated MTU. `timeout` bounds connection, discovery and writes.
    ///
    /// # Errors
    /// Invalid limits, shared connection, ambiguous roles, OS or subscription failure.
    pub async fn connect(
        path: String,
        service: Option<Uuid>,
        mode: BleWriteMode,
        write_limit: usize,
        timeout: Duration,
    ) -> Result<Self> {
        let connection = Connection::system()
            .await
            .map_err(|error| bus_error(&error))?;
        Self::connect_on(connection, path, service, mode, write_limit, timeout).await
    }
    async fn connect_on(
        connection: Connection,
        path: String,
        service: Option<Uuid>,
        mode: BleWriteMode,
        write_limit: usize,
        timeout: Duration,
    ) -> Result<Self> {
        if write_limit == 0
            || write_limit > 512
            || timeout.is_zero()
            || timeout > Duration::from_secs(60)
        {
            return Err(Error::Unsupported("BLE write limit or operation timeout"));
        }
        let device = proxy(&connection, path.clone(), DEVICE).await?;
        if bounded(device.get_property::<bool>("Connected"), timeout).await? {
            return Err(Error::Transport(
                "BLE device is already connected; disconnect it first".into(),
            ));
        }
        // Establish cleanup ownership before Connect, which can finish after cancellation.
        let mut lease = Lease(Some(device.clone()));
        bounded(device.call::<_, _, ()>("Connect", &()), timeout).await?;
        tokio::time::timeout(timeout, async {
            loop {
                if device
                    .get_property::<bool>("ServicesResolved")
                    .await
                    .map_err(|error| bus_error(&error))?
                {
                    return Ok::<_, Error>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|_| Error::Timeout)??;
        let roles = discover(&objects(&connection).await?, &path, service, mode)?;
        let write = proxy(&connection, roles.write, CHARACTERISTIC).await?;
        let notify = proxy(&connection, roles.notify.clone(), CHARACTERISTIC).await?;
        let properties = proxy(&connection, roles.notify, PROPERTIES).await?;
        let mut signals = properties
            .receive_signal("PropertiesChanged")
            .await
            .map_err(|error| bus_error(&error))?;
        let (sender, incoming) = mpsc::channel(256);
        let overflow = Arc::new(AtomicBool::new(false));
        let failed = Arc::clone(&overflow);
        let listener = tokio::spawn(async move {
            while let Some(signal) = signals.next().await {
                let Ok((interface, mut changed, _invalidated)) =
                    signal
                        .body()
                        .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                else {
                    failed.store(true, Ordering::Release);
                    break;
                };
                if interface != CHARACTERISTIC {
                    continue;
                }
                let Some(value) = changed.remove("Value") else {
                    continue;
                };
                let Ok(packet) = Vec::<u8>::try_from(value) else {
                    failed.store(true, Ordering::Release);
                    break;
                };
                if packet.is_empty() || packet.len() > 65536 || sender.try_send(packet).is_err() {
                    failed.store(true, Ordering::Release);
                    break;
                }
            }
        });
        let mut link = Self {
            device,
            write,
            notify,
            incoming,
            overflow,
            listener,
            write_limit,
            command: roles.command,
            timeout,
            poisoned: false,
            closed: false,
        };
        // The link now owns cleanup, including failures during StartNotify.
        lease.0 = None;
        if let Err(error) = bounded(link.notify.call::<_, _, ()>("StartNotify", &()), timeout).await
        {
            let _ = link.close().await;
            return Err(error);
        }
        Ok(link)
    }
    fn ready(&self) -> Result<()> {
        if self.closed {
            Err(Error::Disconnected)
        } else if self.poisoned || self.overflow.load(Ordering::Acquire) {
            Err(Error::Transport(
                "BLE operation interrupted, notification invalid or queue full; reconnect".into(),
            ))
        } else {
            Ok(())
        }
    }
    fn purge_packets(&mut self) -> Result<()> {
        self.ready()?;
        for _ in 0..256 {
            if self.incoming.try_recv().is_err() {
                return self.ready();
            }
        }
        if !self.incoming.is_empty() {
            self.poisoned = true;
            return Err(Error::Transport("BLE purge exceeded 256 packets".into()));
        }
        self.ready()
    }
    /// Stops notification delivery and disconnects, attempting both even on failure.
    ///
    /// # Errors
    /// OS stop/disconnect failure or timeout. Drop retries disconnection if canceled.
    pub async fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.listener.abort();
        let stopped = bounded(
            self.notify.call::<_, _, ()>("StopNotify", &()),
            self.timeout,
        )
        .await;
        let disconnected = bounded(
            self.device.call::<_, _, ()>("Disconnect", &()),
            self.timeout,
        )
        .await;
        if disconnected.is_ok() {
            self.closed = true;
        }
        stopped?;
        disconnected
    }
}
impl PacketLink for NativeBle {
    fn max_packet_len(&self) -> usize {
        self.write_limit
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.ready()?;
        if packet.is_empty() || packet.len() > self.write_limit {
            return Err(Error::Unsupported(
                "BLE packet exceeds selected write capacity",
            ));
        }
        let options: HashMap<&str, Value<'_>> = HashMap::from([(
            "type",
            Value::from(if self.command { "command" } else { "request" }),
        )]);
        self.poisoned = true;
        bounded(
            self.write
                .call::<_, _, ()>("WriteValue", &(packet, options)),
            self.timeout,
        )
        .await?;
        self.poisoned = false;
        Ok(())
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.ready()?;
        receive_packet(&mut self.incoming, &self.overflow, timeout).await
    }

    fn purge(&mut self) -> impl Future<Output = Result<()>> {
        core::future::ready(self.purge_packets())
    }
}
impl Drop for NativeBle {
    fn drop(&mut self) {
        self.listener.abort();
        if !self.closed {
            drop(Lease(Some(self.device.clone())));
        }
    }
}
async fn receive_packet(
    incoming: &mut mpsc::Receiver<Vec<u8>>,
    overflow: &AtomicBool,
    timeout: Duration,
) -> Result<Vec<u8>> {
    if overflow.load(Ordering::Acquire) {
        return Err(Error::Transport("BLE notification queue failed".into()));
    }
    let packet = tokio::time::timeout(timeout, incoming.recv())
        .await
        .map_err(|_| Error::Timeout)?;
    if overflow.load(Ordering::Acquire) {
        return Err(Error::Transport("BLE notification queue failed".into()));
    }
    packet.ok_or(Error::Disconnected)
}
struct Lease(Option<Proxy<'static>>);
impl Drop for Lease {
    fn drop(&mut self) {
        if let (Some(device), Ok(runtime)) = (self.0.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(async move {
                let _ = bounded(
                    device.call::<_, _, ()>("Disconnect", &()),
                    Duration::from_secs(5),
                )
                .await;
            });
        }
    }
}
async fn bounded<T>(future: impl Future<Output = zbus::Result<T>>, timeout: Duration) -> Result<T> {
    tokio::time::timeout(timeout, future)
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|error| bus_error(&error))
}
fn bus_error(error: &zbus::Error) -> Error {
    Error::Transport(error.to_string())
}
async fn proxy(
    connection: &Connection,
    path: String,
    interface: &'static str,
) -> Result<Proxy<'static>> {
    Proxy::new_owned(connection.clone(), "org.bluez", path, interface)
        .await
        .map_err(|error| bus_error(&error))
}
async fn objects(connection: &Connection) -> Result<Objects> {
    let proxy = proxy(connection, "/".into(), "org.freedesktop.DBus.ObjectManager").await?;
    bounded(
        proxy.call("GetManagedObjects", &()),
        Duration::from_secs(10),
    )
    .await
}
fn discover(
    objects: &Objects,
    device: &str,
    service: Option<Uuid>,
    mode: BleWriteMode,
) -> Result<Roles> {
    let mut candidates = Vec::new();
    for (path, interfaces) in objects {
        let Some(properties) = interfaces.get(SERVICE) else {
            continue;
        };
        let parent = properties
            .get("Device")
            .and_then(|value| value.try_clone().ok())
            .and_then(|value| OwnedObjectPath::try_from(value).ok());
        if parent.is_none_or(|parent| parent.as_str() != device) {
            continue;
        }
        if let Some(expected) = service {
            let actual = properties
                .get("UUID")
                .and_then(|value| <&str>::try_from(value).ok())
                .and_then(|value| Uuid::parse_str(value).ok());
            if actual != Some(expected) {
                continue;
            }
        }
        let mut characteristics = Vec::new();
        for (char_path, interfaces) in objects {
            let Some(properties) = interfaces.get(CHARACTERISTIC) else {
                continue;
            };
            let parent = properties
                .get("Service")
                .and_then(|value| value.try_clone().ok())
                .and_then(|value| OwnedObjectPath::try_from(value).ok());
            if parent.as_ref() != Some(path) {
                continue;
            }
            let flags = properties
                .get("Flags")
                .and_then(|value| value.try_clone().ok())
                .and_then(|value| Vec::<String>::try_from(value).ok())
                .ok_or_else(|| {
                    Error::Protocol("BLE characteristic flags missing or invalid".into())
                })?;
            characteristics.push(Characteristic {
                path: char_path.to_string(),
                flags,
            });
        }
        if let Some(roles) = select_roles(&characteristics, mode)? {
            candidates.push(roles);
        }
    }
    if candidates.len() != 1 {
        return Err(Error::Unsupported(
            "BLE requires exactly one unambiguous UART service",
        ));
    }
    candidates.pop().ok_or(Error::Disconnected)
}
fn select_roles(characteristics: &[Characteristic], mode: BleWriteMode) -> Result<Option<Roles>> {
    let writers: Vec<_> = characteristics
        .iter()
        .filter(|value| match mode {
            BleWriteMode::PreferResponse => {
                value.has("write") || value.has("write-without-response")
            }
            BleWriteMode::WithoutResponse => value.has("write-without-response"),
        })
        .collect();
    let readers: Vec<_> = characteristics
        .iter()
        .filter(|value| value.has("notify") || value.has("indicate"))
        .collect();
    if writers.is_empty() || readers.is_empty() {
        return Ok(None);
    }
    if writers.len() != 1 || readers.len() != 1 {
        return Err(Error::Unsupported("BLE characteristic roles are ambiguous"));
    }
    let write = writers.first().ok_or(Error::Disconnected)?;
    let notify = readers.first().ok_or(Error::Disconnected)?;
    Ok(Some(Roles {
        write: write.path.clone(),
        notify: notify.path.clone(),
        command: matches!(mode, BleWriteMode::WithoutResponse) || !write.has("write"),
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    fn characteristic(path: &str, flags: &[&str]) -> Characteristic {
        Characteristic {
            path: path.into(),
            flags: flags.iter().map(|value| (*value).into()).collect(),
        }
    }
    #[test]
    fn uart_roles_prefer_acknowledged_writes_and_allow_one_shared_characteristic() {
        let values = [
            characteristic("/write", &["write", "write-without-response"]),
            characteristic("/notify", &["notify"]),
        ];
        let roles = select_roles(&values, BleWriteMode::PreferResponse)
            .ok()
            .flatten();
        assert!(roles.as_ref().is_some_and(|roles| !roles.command
            && roles.write == "/write"
            && roles.notify == "/notify"));
        assert!(
            select_roles(&values, BleWriteMode::WithoutResponse)
                .ok()
                .flatten()
                .is_some_and(|roles| roles.command)
        );
        let values = [characteristic(
            "/shared",
            &["write-without-response", "indicate"],
        )];
        assert!(
            select_roles(&values, BleWriteMode::PreferResponse)
                .ok()
                .flatten()
                .is_some_and(|roles| roles.command && roles.write == roles.notify)
        );
    }
    #[test]
    fn missing_and_ambiguous_roles_never_choose_the_first_characteristic() {
        assert!(
            select_roles(&[], BleWriteMode::PreferResponse)
                .ok()
                .flatten()
                .is_none()
        );
        let values = [
            characteristic("/one", &["write", "notify"]),
            characteristic("/two", &["write"]),
        ];
        assert!(select_roles(&values, BleWriteMode::PreferResponse).is_err());
        assert!(
            select_roles(&values, BleWriteMode::WithoutResponse)
                .ok()
                .flatten()
                .is_none()
        );
        let values = [
            characteristic("/one", &["write", "notify"]),
            characteristic("/two", &["indicate"]),
        ];
        assert!(select_roles(&values, BleWriteMode::PreferResponse).is_err());
    }
    #[test]
    fn notification_receive_cancellation_retains_packet_boundaries() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (sender, mut receiver) = mpsc::channel(2);
            let failed = AtomicBool::new(false);
            {
                let mut future = core::pin::pin!(receive_packet(
                    &mut receiver,
                    &failed,
                    Duration::from_secs(1)
                ));
                assert!(
                    future
                        .as_mut()
                        .poll(&mut core::task::Context::from_waker(
                            core::task::Waker::noop()
                        ))
                        .is_pending()
                );
            }
            assert!(sender.try_send(vec![1, 2, 3]).is_ok());
            assert_eq!(
                receive_packet(&mut receiver, &failed, Duration::ZERO)
                    .await
                    .ok(),
                Some(vec![1, 2, 3])
            );
            assert!(matches!(
                receive_packet(&mut receiver, &failed, Duration::ZERO).await,
                Err(Error::Timeout)
            ));
            failed.store(true, Ordering::Release);
            assert!(matches!(
                receive_packet(&mut receiver, &failed, Duration::ZERO).await,
                Err(Error::Transport(_))
            ));
            failed.store(false, Ordering::Release);
            drop(sender);
            assert!(matches!(
                receive_packet(&mut receiver, &failed, Duration::ZERO).await,
                Err(Error::Disconnected)
            ));
        });
    }
}

#[cfg(test)]
mod bus_tests;
