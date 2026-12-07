//! Linux BLE UART carriage through `BlueZ`'s D-Bus GATT API, without libdbus.
use super::ble_shared::{
    BleChannelConfig, BleUartCharacteristics, BleWriteMode, Characteristic, NotificationInbox,
    Roles, receive_packet, select_explicit_roles, select_roles,
};
use core::{future::Future, time::Duration};
use divecomputer_core::{
    Error, Result,
    transport::{PacketLink, UnacknowledgedPacketLink},
};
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
/// Native Linux BLE UART link with property-based GATT role discovery.
/// Requires a Tokio runtime with time and I/O enabled and the OS `BlueZ` service.
/// The backend uses pure Rust D-Bus and does not link libdbus. A unique writable
/// and notifying characteristic must exist within exactly one candidate service.
/// Canceled reads retain notifications. Failed or canceled writes require reconnecting.
/// Await close to stop notifications and disconnect; drop schedules best-effort cleanup.
pub struct NativeBle {
    device: Proxy<'static>,
    primary: NativeBleChannel,
    secondary: Option<NativeBleChannel>,
    merged: Option<NotificationInbox>,
    timeout: Duration,
    closed: bool,
}
/// One subscribed GATT channel borrowed from its owning [`NativeBle`] connection.
/// Reads preserve packets when canceled. Failed or canceled writes poison this channel.
/// The connection owns subscription cleanup and disconnection.
pub struct NativeBleChannel {
    write: Proxy<'static>,
    notify: Proxy<'static>,
    incoming: mpsc::Receiver<Vec<u8>>,
    overflow: Arc<AtomicBool>,
    listener: JoinHandle<()>,
    write_limit: usize,
    write_kind: WriteKind,
    without_response: bool,
    timeout: Duration,
    poisoned: bool,
    closed: bool,
}
#[derive(Clone, Copy)]
enum WriteKind {
    Request,
    Command,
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
    /// Connects exact documented service/write/notification UUIDs.
    /// The selected properties must support the requested write mode and notifications.
    /// Uses the same limits and cleanup contract as [`Self::connect`].
    ///
    /// # Errors
    /// Missing or duplicated UUIDs, incompatible properties, limits or D-Bus failures.
    pub async fn connect_characteristics(
        path: String,
        endpoints: BleUartCharacteristics,
        mode: BleWriteMode,
        write_limit: usize,
        timeout: Duration,
    ) -> Result<Self> {
        let connection = Connection::system()
            .await
            .map_err(|error| bus_error(&error))?;
        Self::connect_selected_on(
            connection,
            path,
            Some(endpoints.service),
            mode,
            write_limit,
            timeout,
            Some(endpoints),
        )
        .await
    }
    async fn connect_on(
        connection: Connection,
        path: String,
        service: Option<Uuid>,
        mode: BleWriteMode,
        write_limit: usize,
        timeout: Duration,
    ) -> Result<Self> {
        Self::connect_selected_on(connection, path, service, mode, write_limit, timeout, None).await
    }
    async fn connect_selected_on(
        connection: Connection,
        path: String,
        service: Option<Uuid>,
        mode: BleWriteMode,
        write_limit: usize,
        timeout: Duration,
        endpoints: Option<BleUartCharacteristics>,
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
        wait_for_services(&device, timeout).await?;
        let roles = discover(
            &objects(&connection).await?,
            &path,
            service,
            mode,
            endpoints,
        )?;
        let primary = NativeBleChannel::subscribe(&connection, roles, write_limit, timeout).await?;
        let link = Self {
            device,
            primary,
            secondary: None,
            merged: None,
            timeout,
            closed: false,
        };
        lease.0 = None;
        Ok(link)
    }
    /// Connects two exact GATT channels on one owned connection.
    /// Subscribes `first` completely before `second`, for credit-controlled radios.
    /// Both channels must use distinct notification characteristics. No commands are sent.
    /// Await [`Self::close`] after releasing borrowed channels, including after errors.
    ///
    /// # Errors
    /// Invalid limits, shared notification UUIDs, discovery or subscription failure.
    /// Failure on the second channel stops the first and disconnects.
    pub async fn connect_channels(
        path: String,
        first: BleChannelConfig,
        second: BleChannelConfig,
        timeout: Duration,
    ) -> Result<Self> {
        let connection = Connection::system()
            .await
            .map_err(|error| bus_error(&error))?;
        Self::connect_channels_on(connection, path, first, second, timeout).await
    }
    async fn connect_channels_on(
        connection: Connection,
        path: String,
        first: BleChannelConfig,
        second: BleChannelConfig,
        timeout: Duration,
    ) -> Result<Self> {
        first.validate()?;
        second.validate()?;
        if first.endpoints.notify == second.endpoints.notify {
            return Err(Error::Unsupported(
                "BLE channels require distinct notification UUIDs",
            ));
        }
        let mut link = Self::connect_selected_on(
            connection.clone(),
            path.clone(),
            Some(first.endpoints.service),
            first.mode,
            first.write_limit,
            timeout,
            Some(first.endpoints),
        )
        .await?;
        let result = async {
            let roles = discover(
                &objects(&connection).await?,
                &path,
                Some(second.endpoints.service),
                second.mode,
                Some(second.endpoints),
            )?;
            NativeBleChannel::subscribe(&connection, roles, second.write_limit, timeout).await
        }
        .await;
        match result {
            Ok(channel) => {
                link.secondary = Some(channel);
                Ok(link)
            }
            Err(error) => {
                let _ = link.close().await;
                Err(error)
            }
        }
    }
    /// Connects data/control channels whose notifications share one ordered inbox.
    /// `control` must require writes without response. The OS signal stream is
    /// captured before connection and either subscription, preserving initial data.
    /// Use the returned link's `PacketLink` and `AuxiliaryPacketLink` capabilities;
    /// separate channel borrowing is disabled. Pairing remains with the OS.
    ///
    /// # Errors
    /// Invalid roles, capacity, connection, subscription or notification-stream errors.
    pub async fn connect_auxiliary_channels(
        path: String,
        data: BleChannelConfig,
        control: BleChannelConfig,
        timeout: Duration,
    ) -> Result<Self> {
        let connection = Connection::system()
            .await
            .map_err(|error| bus_error(&error))?;
        Self::connect_auxiliary_on(connection, path, data, control, timeout).await
    }
    async fn connect_auxiliary_on(
        connection: Connection,
        path: String,
        data: BleChannelConfig,
        control: BleChannelConfig,
        timeout: Duration,
    ) -> Result<Self> {
        if !matches!(control.mode, BleWriteMode::WithoutResponse) {
            return Err(Error::Unsupported(
                "BLE auxiliary writes must be without response",
            ));
        }
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.bluez")
            .map_err(|e| Error::Transport(e.to_string()))?
            .interface(PROPERTIES)
            .map_err(|e| Error::Transport(e.to_string()))?
            .member("PropertiesChanged")
            .map_err(|e| Error::Transport(e.to_string()))?
            .path_namespace(path.as_str())
            .map_err(|e| Error::Transport(e.to_string()))?
            .build();
        let source = zbus::MessageStream::for_match_rule(rule, &connection, Some(512))
            .await
            .map_err(|error| bus_error(&error))?;
        let mut link =
            Self::connect_channels_on(connection.clone(), path.clone(), data, control, timeout)
                .await?;
        let routes = async {
            let objects = objects(&connection).await?;
            let data = discover(
                &objects,
                &path,
                Some(data.endpoints.service),
                data.mode,
                Some(data.endpoints),
            )?;
            let control = discover(
                &objects,
                &path,
                Some(control.endpoints.service),
                control.mode,
                Some(control.endpoints),
            )?;
            Ok::<_, Error>([data.notify, control.notify])
        }
        .await;
        let paths = match routes {
            Ok(paths) => paths,
            Err(error) => {
                let _ = link.close().await;
                return Err(error);
            }
        };
        link.primary.detach_notifications().await;
        if let Some(channel) = &mut link.secondary {
            channel.detach_notifications().await;
        }
        let packets = source.filter_map(move |message| {
            core::future::ready(match message {
                Ok(message) => match auxiliary_notification(&message, &paths) {
                    Ok(packet) => packet.map(Ok),
                    Err(error) => Some(Err(error)),
                },
                Err(error) => Some(Err(bus_error(&error))),
            })
        });
        link.merged = Some(NotificationInbox::collect(packets));
        Ok(link)
    }
    fn ready(&self) -> Result<()> {
        if self.closed {
            return Err(Error::Disconnected);
        }
        self.primary.ready()?;
        if let Some(inbox) = &self.merged {
            inbox.ready()?;
            self.secondary
                .as_ref()
                .ok_or(Error::Disconnected)?
                .ready()?;
        }
        Ok(())
    }
    /// Borrows both channels in subscription order, retaining connection ownership.
    ///
    /// # Errors
    /// Returns `Unsupported` for a single-channel connection, or `Disconnected` after close.
    pub fn channels(&mut self) -> Result<(&mut NativeBleChannel, &mut NativeBleChannel)> {
        if self.merged.is_some() {
            return Err(Error::Unsupported("auxiliary BLE channels share one inbox"));
        }
        if self.closed {
            return Err(Error::Disconnected);
        }
        let secondary = self
            .secondary
            .as_mut()
            .ok_or(Error::Unsupported("BLE connection has only one channel"))?;
        Ok((&mut self.primary, secondary))
    }
    /// Stops every subscription and disconnects, attempting all operations after errors.
    ///
    /// # Errors
    /// Returns the first stop/disconnect failure. Drop retries disconnection if canceled.
    pub async fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        if let Some(inbox) = &self.merged {
            inbox.stop();
        }
        let first = self.primary.stop().await;
        let second = if let Some(channel) = &mut self.secondary {
            channel.stop().await
        } else {
            Ok(())
        };
        let disconnected = bounded(
            self.device.call::<_, _, ()>("Disconnect", &()),
            self.timeout,
        )
        .await;
        if disconnected.is_ok() {
            self.closed = true;
        }
        first?;
        second?;
        disconnected
    }
}
impl NativeBleChannel {
    async fn subscribe(
        connection: &Connection,
        roles: Roles,
        write_limit: usize,
        timeout: Duration,
    ) -> Result<Self> {
        let write = proxy(connection, roles.write, CHARACTERISTIC).await?;
        let notify = proxy(connection, roles.notify.clone(), CHARACTERISTIC).await?;
        let properties = proxy(connection, roles.notify, PROPERTIES).await?;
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
            write,
            notify,
            incoming,
            overflow,
            listener,
            write_limit,
            write_kind: if roles.command {
                WriteKind::Command
            } else {
                WriteKind::Request
            },
            without_response: roles.without_response,
            timeout,
            poisoned: false,
            closed: false,
        };
        if let Err(error) = bounded(link.notify.call::<_, _, ()>("StartNotify", &()), timeout).await
        {
            let _ = link.stop().await;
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
    // Only the merged inbox owns reads after auxiliary setup. Join the old
    // collector before clearing its state, so it cannot set overflow afterward.
    async fn detach_notifications(&mut self) {
        self.listener.abort();
        let _ = (&mut self.listener).await;
        self.incoming.close();
        while self.incoming.try_recv().is_ok() {}
        self.overflow.store(false, Ordering::Release);
    }
    async fn stop(&mut self) -> Result<()> {
        self.listener.abort();
        if self.closed {
            return Ok(());
        }
        bounded(
            self.notify.call::<_, _, ()>("StopNotify", &()),
            self.timeout,
        )
        .await?;
        self.closed = true;
        Ok(())
    }
}
impl NativeBleChannel {
    async fn write_packet(&mut self, packet: &[u8], kind: WriteKind) -> Result<()> {
        self.ready()?;
        if packet.is_empty() || packet.len() > self.write_limit {
            return Err(Error::Unsupported(
                "BLE packet exceeds selected write capacity",
            ));
        }
        let options: HashMap<&str, Value<'_>> = HashMap::from([(
            "type",
            Value::from(match kind {
                WriteKind::Command => "command",
                WriteKind::Request => "request",
            }),
        )]);
        if matches!(kind, WriteKind::Command) && !self.without_response {
            return Err(Error::Unsupported(
                "BLE characteristic cannot write without response",
            ));
        }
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
}
impl PacketLink for NativeBleChannel {
    fn max_packet_len(&self) -> usize {
        self.write_limit
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.write_packet(packet, self.write_kind).await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.ready()?;
        receive_packet(&mut self.incoming, &self.overflow, timeout).await
    }

    fn purge(&mut self) -> impl Future<Output = Result<()>> {
        core::future::ready(self.purge_packets())
    }
}
impl PacketLink for NativeBle {
    fn max_packet_len(&self) -> usize {
        self.primary.max_packet_len()
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.ready()?;
        self.primary.send(packet).await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.ready()?;
        if let Some(inbox) = &mut self.merged {
            inbox.receive(timeout).await
        } else {
            self.primary.receive(timeout).await
        }
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        if let Some(inbox) = &mut self.merged {
            inbox.purge()
        } else {
            self.primary.purge().await
        }
    }
}
impl UnacknowledgedPacketLink for NativeBleChannel {
    async fn send_without_response(&mut self, packet: &[u8]) -> Result<()> {
        self.write_packet(packet, WriteKind::Command).await
    }
}
impl UnacknowledgedPacketLink for NativeBle {
    async fn send_without_response(&mut self, packet: &[u8]) -> Result<()> {
        self.ready()?;
        self.primary.send_without_response(packet).await
    }
}
impl divecomputer_core::transport::AuxiliaryPacketLink for NativeBle {
    async fn send_auxiliary(&mut self, packet: &[u8]) -> Result<()> {
        self.ready()?;
        if self.merged.is_none() {
            return Err(Error::Unsupported("BLE auxiliary inbox not configured"));
        }
        self.secondary
            .as_mut()
            .ok_or(Error::Disconnected)?
            .send(packet)
            .await
    }
}
impl Drop for NativeBleChannel {
    fn drop(&mut self) {
        self.listener.abort();
    }
}
impl Drop for NativeBle {
    fn drop(&mut self) {
        if !self.closed {
            drop(Lease(Some(self.device.clone())));
        }
    }
}
fn auxiliary_notification(message: &zbus::Message, paths: &[String; 2]) -> Result<Option<Vec<u8>>> {
    if !message
        .header()
        .path()
        .is_some_and(|path| paths.iter().any(|selected| selected == path.as_str()))
    {
        return Ok(None);
    }
    let (interface, mut changed, _) = message
        .body()
        .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
        .map_err(|error| bus_error(&error))?;
    if interface != CHARACTERISTIC {
        return Ok(None);
    }
    changed
        .remove("Value")
        .map(|value| {
            Vec::<u8>::try_from(value).map_err(|error| Error::Transport(error.to_string()))
        })
        .transpose()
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
async fn wait_for_services(device: &Proxy<'_>, timeout: Duration) -> Result<()> {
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
    .map_err(|_| Error::Timeout)?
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
    endpoints: Option<BleUartCharacteristics>,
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
                uuid: properties
                    .get("UUID")
                    .and_then(|value| <&str>::try_from(value).ok())
                    .and_then(|value| Uuid::parse_str(value).ok()),
                path: char_path.to_string(),
                flags,
            });
        }
        let roles = if let Some(endpoints) = endpoints {
            Some(select_explicit_roles(&characteristics, endpoints, mode)?)
        } else {
            select_roles(&characteristics, mode)?
        };
        if let Some(roles) = roles {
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
#[cfg(test)]
mod bus_tests;
