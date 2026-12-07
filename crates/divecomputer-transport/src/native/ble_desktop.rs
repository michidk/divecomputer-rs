//! Windows and macOS GATT UART carriage through the OS Bluetooth APIs.
use super::ble_shared::{
    BleChannelConfig, BleUartCharacteristics, BleWriteMode, Characteristic, NotificationInbox,
    receive_packet, select_explicit_roles, select_roles,
};
use btleplug::{
    api::{Central, CharPropFlags, Manager as _, Peripheral as _, ScanFilter, WriteType},
    platform::{Adapter, Manager, Peripheral},
};
use core::{future::Future, time::Duration};
use divecomputer_core::{
    Error, Result,
    transport::{PacketLink, UnacknowledgedPacketLink},
};
use futures_util::StreamExt;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::{sync::mpsc, task::JoinHandle};
use uuid::Uuid;

/// One discovered OS peripheral. The retained handle selects the exact adapter/device.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct BleDeviceInfo {
    /// OS-rendered device identifier, suitable for display and saved preferences.
    pub path: String,
    /// Advertised local name, when supplied by the OS.
    pub name: Option<String>,
    peripheral: Peripheral,
    adapter: Adapter,
}
/// Native Windows/macOS BLE UART with bounded notification buffering.
/// Requires a Tokio runtime. OS pairing and application Bluetooth permission stay
/// with the host. Scan results retain their exact OS handles; names never select devices.
/// Canceled reads retain packets. Failed or canceled writes require reconnection.
/// Await [`Self::close`] on every exit path; drop schedules best-effort disconnection.
pub struct NativeBle {
    peripheral: Peripheral,
    adapter: Adapter,
    primary: NativeBleChannel,
    secondary: Option<NativeBleChannel>,
    merged: Option<NotificationInbox>,
    timeout: Duration,
    closed: bool,
}
/// A subscribed GATT channel borrowed from its owning [`NativeBle`] connection.
/// Canceled reads retain packets. Failed or canceled writes poison this channel.
/// The connection owns subscription cleanup and disconnection.
pub struct NativeBleChannel {
    peripheral: Peripheral,
    write: btleplug::api::Characteristic,
    notify: btleplug::api::Characteristic,
    incoming: mpsc::Receiver<Vec<u8>>,
    overflow: Arc<AtomicBool>,
    listener: JoinHandle<()>,
    write_limit: usize,
    write_type: WriteType,
    without_response: bool,
    timeout: Duration,
    poisoned: bool,
    closed: bool,
}
impl NativeBle {
    /// Scans every available adapter for `duration`, then stops all scans before returning.
    /// Both duration and the timeout of each OS operation must be in 1 ns..=60 s.
    /// Canceled scans schedule cleanup while their Tokio runtime remains available.
    ///
    /// # Errors
    /// Invalid limits, no adapter, excessive device counts, OS permission or scan failure.
    pub async fn scan(duration: Duration, timeout: Duration) -> Result<Vec<BleDeviceInfo>> {
        valid_timeout(duration)?;
        valid_timeout(timeout)?;
        let manager = bounded(Manager::new(), timeout).await?;
        let adapters = bounded(manager.adapters(), timeout).await?;
        if adapters.is_empty() || adapters.len() > 16 {
            return Err(Error::Unsupported(
                "BLE adapter count must be between 1 and 16",
            ));
        }
        let mut scans = Vec::new();
        for adapter in adapters {
            // Own cleanup before start_scan, which may finish after a dropped future.
            scans.push(ScanLease(Some(adapter.clone())));
            bounded(adapter.start_scan(ScanFilter::default()), timeout).await?;
        }
        tokio::time::sleep(duration).await;
        let mut devices = Vec::new();
        for scan in &mut scans {
            let adapter = scan.0.as_ref().ok_or(Error::Disconnected)?.clone();
            bounded(adapter.stop_scan(), timeout).await?;
            scan.0 = None;
            let peripherals = bounded(adapter.peripherals(), timeout).await?;
            if devices.len().saturating_add(peripherals.len()) > 1024 {
                return Err(Error::Unsupported("BLE discovery exceeds 1024 devices"));
            }
            for peripheral in peripherals {
                let properties = bounded(peripheral.properties(), timeout).await?;
                devices.push(BleDeviceInfo {
                    path: peripheral.id().to_string(),
                    name: properties.and_then(|properties| properties.local_name),
                    peripheral,
                    adapter: adapter.clone(),
                });
            }
        }
        devices.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(devices)
    }
    /// Connects a selected scan result and subscribes before returning the link.
    /// `service` optionally restricts UART role discovery. Exactly one service must
    /// contain an unambiguous writer and notification/indication characteristic.
    /// `write_limit` is 1..=512 bytes, capped further by the OS-reported ATT MTU.
    /// The OS owns pairing; an already connected peripheral is rejected.
    ///
    /// # Errors
    /// Invalid limits, shared connection, ambiguous roles, OS or subscription failure.
    pub async fn connect_device(
        device: BleDeviceInfo,
        service: Option<Uuid>,
        mode: BleWriteMode,
        write_limit: usize,
        timeout: Duration,
    ) -> Result<Self> {
        Self::connect_selected(device, service, mode, write_limit, timeout, None).await
    }
    /// Connects exact documented UART characteristics, validating their properties.
    /// Other writable/notifying characteristics in the service are ignored.
    /// Uses the same payload, deadline and cleanup contract as [`Self::connect_device`].
    ///
    /// # Errors
    /// Missing or duplicated UUIDs, incompatible properties, limits or OS failures.
    pub async fn connect_device_characteristics(
        device: BleDeviceInfo,
        endpoints: BleUartCharacteristics,
        mode: BleWriteMode,
        write_limit: usize,
        timeout: Duration,
    ) -> Result<Self> {
        Self::connect_selected(
            device,
            Some(endpoints.service),
            mode,
            write_limit,
            timeout,
            Some(endpoints),
        )
        .await
    }
    async fn connect_selected(
        device: BleDeviceInfo,
        service: Option<Uuid>,
        mode: BleWriteMode,
        write_limit: usize,
        timeout: Duration,
        endpoints: Option<BleUartCharacteristics>,
    ) -> Result<Self> {
        valid_timeout(timeout)?;
        if !(1..=512).contains(&write_limit) {
            return Err(Error::Unsupported(
                "BLE write limit must be between 1 and 512",
            ));
        }
        let peripheral = device.peripheral;
        if bounded(peripheral.is_connected(), timeout).await? {
            return Err(Error::Transport(
                "BLE device is already connected; disconnect it first".into(),
            ));
        }
        let mut lease = ConnectionLease(Some((peripheral.clone(), device.adapter.clone())));
        bounded(peripheral.connect(), timeout).await?;
        bounded(peripheral.discover_services(), timeout).await?;
        let (write, notify, command, without_response) =
            discover_roles(&peripheral.services(), service, mode, endpoints)?;
        let write_limit = payload_limit(write_limit, peripheral.mtu())?;
        let primary = NativeBleChannel::subscribe(
            peripheral.clone(),
            write,
            notify,
            command,
            without_response,
            write_limit,
            timeout,
        )
        .await?;
        let link = Self {
            peripheral,
            adapter: device.adapter,
            primary,
            secondary: None,
            merged: None,
            timeout,
            closed: false,
        };
        lease.0 = None;
        Ok(link)
    }
    /// Connects two exact GATT channels with ordered, awaited subscriptions.
    /// `first` is fully subscribed before `second`. Both channels share one owned
    /// peripheral connection and must have distinct notification UUIDs.
    ///
    /// # Errors
    /// Invalid limits, shared notification UUIDs, discovery or subscription failure.
    /// Second-channel failure stops the first subscription and disconnects.
    pub async fn connect_device_channels(
        device: BleDeviceInfo,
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
        let mut link = Self::connect_selected(
            device,
            Some(first.endpoints.service),
            first.mode,
            first.write_limit,
            timeout,
            Some(first.endpoints),
        )
        .await?;
        let result = async {
            let (write, notify, command, without_response) = discover_roles(
                &link.peripheral.services(),
                Some(second.endpoints.service),
                second.mode,
                Some(second.endpoints),
            )?;
            let write_limit = payload_limit(second.write_limit, link.peripheral.mtu())?;
            NativeBleChannel::subscribe(
                link.peripheral.clone(),
                write,
                notify,
                command,
                without_response,
                write_limit,
                timeout,
            )
            .await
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
    /// Connects data/control channels with notifications in OS arrival order.
    /// `control` must require writes without response. A single notification stream
    /// is captured before connection/subscription, and serves both characteristics.
    /// Separate channel borrowing is disabled; use `AuxiliaryPacketLink` for control.
    ///
    /// # Errors
    /// Invalid roles, capacity, connection, subscription or OS notification failure.
    pub async fn connect_device_auxiliary(
        device: BleDeviceInfo,
        data: BleChannelConfig,
        control: BleChannelConfig,
        timeout: Duration,
    ) -> Result<Self> {
        valid_timeout(timeout)?;
        if !matches!(control.mode, BleWriteMode::WithoutResponse) {
            return Err(Error::Unsupported(
                "BLE auxiliary writes must be without response",
            ));
        }
        let source = bounded(device.peripheral.notifications(), timeout).await?;
        let data_uuid = data.endpoints.notify;
        let control_uuid = control.endpoints.notify;
        let packets = source.filter_map(move |packet| {
            core::future::ready(
                (packet.uuid == data_uuid || packet.uuid == control_uuid)
                    .then_some(Ok(packet.value)),
            )
        });
        // Pump the OS stream before subscriptions can emit a response. Merely
        // owning the btleplug stream does not drain its small broadcast receiver.
        let inbox = NotificationInbox::collect(packets);
        let mut link = Self::connect_device_channels(device, data, control, timeout).await?;
        link.primary.detach_notifications().await;
        if let Some(channel) = &mut link.secondary {
            channel.detach_notifications().await;
        }
        link.merged = Some(inbox);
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
        let disconnected = bounded(self.peripheral.disconnect(), self.timeout).await;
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
        peripheral: Peripheral,
        write: btleplug::api::Characteristic,
        notify: btleplug::api::Characteristic,
        command: bool,
        without_response: bool,
        write_limit: usize,
        timeout: Duration,
    ) -> Result<Self> {
        let mut notifications = bounded(peripheral.notifications(), timeout).await?;
        let (sender, incoming) = mpsc::channel(256);
        let overflow = Arc::new(AtomicBool::new(false));
        let failed = Arc::clone(&overflow);
        let notify_uuid = notify.uuid;
        let listener = tokio::spawn(async move {
            while let Some(notification) = notifications.next().await {
                if notification.uuid != notify_uuid {
                    continue;
                }
                let packet = notification.value;
                if packet.is_empty() || packet.len() > 65536 || sender.try_send(packet).is_err() {
                    failed.store(true, Ordering::Release);
                    break;
                }
            }
        });
        let mut link = Self {
            peripheral,
            write,
            notify,
            incoming,
            overflow,
            listener,
            write_limit,
            without_response,
            write_type: if command {
                WriteType::WithoutResponse
            } else {
                WriteType::WithResponse
            },
            timeout,
            poisoned: false,
            closed: false,
        };
        if let Err(error) = bounded(link.peripheral.subscribe(&link.notify), timeout).await {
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
                "BLE operation interrupted or notification queue failed; reconnect".into(),
            ))
        } else {
            Ok(())
        }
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
        bounded(self.peripheral.unsubscribe(&self.notify), self.timeout).await?;
        self.closed = true;
        Ok(())
    }
}
impl NativeBleChannel {
    async fn write_packet(&mut self, packet: &[u8], write_type: WriteType) -> Result<()> {
        self.ready()?;
        if packet.is_empty() || packet.len() > self.write_limit {
            return Err(Error::Unsupported(
                "BLE packet exceeds selected write capacity",
            ));
        }
        if matches!(write_type, WriteType::WithoutResponse) && !self.without_response {
            return Err(Error::Unsupported(
                "BLE characteristic cannot write without response",
            ));
        }
        self.poisoned = true;
        bounded(
            self.peripheral.write(&self.write, packet, write_type),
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
        self.write_packet(packet, self.write_type).await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.ready()?;
        receive_packet(&mut self.incoming, &self.overflow, timeout).await
    }
    #[allow(clippy::unused_async_trait_impl)] // PacketLink requires an async operation; draining is immediate.
    async fn purge(&mut self) -> Result<()> {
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
        self.write_packet(packet, WriteType::WithoutResponse).await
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
            drop(ConnectionLease(Some((
                self.peripheral.clone(),
                self.adapter.clone(),
            ))));
        }
    }
}
struct ConnectionLease(Option<(Peripheral, Adapter)>);
impl Drop for ConnectionLease {
    fn drop(&mut self) {
        if let (Some((peripheral, adapter)), Ok(runtime)) =
            (self.0.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(async move {
                let _ = bounded(peripheral.disconnect(), Duration::from_secs(5)).await;
                drop(adapter);
            });
        }
    }
}
struct ScanLease(Option<Adapter>);
impl Drop for ScanLease {
    fn drop(&mut self) {
        if let (Some(adapter), Ok(runtime)) = (self.0.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(async move {
                let _ = bounded(adapter.stop_scan(), Duration::from_secs(5)).await;
            });
        }
    }
}
async fn bounded<T>(
    future: impl Future<Output = btleplug::Result<T>>,
    timeout: Duration,
) -> Result<T> {
    tokio::time::timeout(timeout, future)
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|error| Error::Transport(error.to_string()))
}
fn valid_timeout(timeout: Duration) -> Result<()> {
    if timeout.is_zero() || timeout > Duration::from_secs(60) {
        Err(Error::Unsupported(
            "BLE operation duration must be in 1 ns..=60 s",
        ))
    } else {
        Ok(())
    }
}
fn characteristic(value: &btleplug::api::Characteristic) -> Characteristic {
    let mut flags = Vec::new();
    for (flag, name) in [
        (CharPropFlags::WRITE, "write"),
        (
            CharPropFlags::WRITE_WITHOUT_RESPONSE,
            "write-without-response",
        ),
        (CharPropFlags::NOTIFY, "notify"),
        (CharPropFlags::INDICATE, "indicate"),
    ] {
        if value.properties.contains(flag) {
            flags.push(name.into());
        }
    }
    Characteristic {
        uuid: Some(value.uuid),
        path: value.uuid.to_string(),
        flags,
    }
}

fn discover_roles(
    services: &std::collections::BTreeSet<btleplug::api::Service>,
    service: Option<Uuid>,
    mode: BleWriteMode,
    endpoints: Option<BleUartCharacteristics>,
) -> Result<(
    btleplug::api::Characteristic,
    btleplug::api::Characteristic,
    bool,
    bool,
)> {
    let mut candidates = Vec::new();
    for item in services {
        if service.is_some_and(|uuid| item.uuid != uuid) {
            continue;
        }
        let characteristics: Vec<_> = item.characteristics.iter().map(characteristic).collect();
        let roles = if let Some(endpoints) = endpoints {
            Some(select_explicit_roles(&characteristics, endpoints, mode)?)
        } else {
            select_roles(&characteristics, mode)?
        };
        if let Some(roles) = roles {
            let write = item
                .characteristics
                .iter()
                .find(|value| value.uuid.to_string() == roles.write)
                .cloned()
                .ok_or(Error::Disconnected)?;
            let notify = item
                .characteristics
                .iter()
                .find(|value| value.uuid.to_string() == roles.notify)
                .cloned()
                .ok_or(Error::Disconnected)?;
            candidates.push((write, notify, roles.command, roles.without_response));
        }
    }
    if candidates.len() != 1 {
        return Err(Error::Unsupported(
            "BLE requires exactly one unambiguous UART service",
        ));
    }
    candidates.pop().ok_or(Error::Disconnected)
}
fn payload_limit(requested: usize, mtu: u16) -> Result<usize> {
    if !(1..=512).contains(&requested) {
        return Err(Error::Unsupported(
            "BLE write limit must be between 1 and 512",
        ));
    }
    let limit = requested.min(usize::from(mtu.saturating_sub(3)));
    if limit == 0 {
        return Err(Error::Unsupported("BLE ATT MTU is too small"));
    }
    Ok(limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn endpoint(id: u128, properties: CharPropFlags) -> btleplug::api::Characteristic {
        btleplug::api::Characteristic {
            uuid: Uuid::from_u128(id),
            service_uuid: Uuid::from_u128(1),
            properties,
            descriptors: BTreeSet::new(),
        }
    }
    #[test]
    fn att_payload_limits_and_operation_deadlines_are_checked() {
        assert_eq!(payload_limit(512, 23).ok(), Some(20));
        assert_eq!(payload_limit(20, 247).ok(), Some(20));
        assert!(payload_limit(0, 23).is_err());
        assert!(payload_limit(513, 600).is_err());
        assert!(payload_limit(20, 3).is_err());
        assert!(valid_timeout(Duration::ZERO).is_err());
        assert!(valid_timeout(Duration::from_secs(61)).is_err());
        assert!(valid_timeout(Duration::from_secs(60)).is_ok());
    }
    #[test]
    fn service_selection_rejects_ambiguity_and_honors_restriction() {
        let write = endpoint(
            2,
            CharPropFlags::WRITE | CharPropFlags::WRITE_WITHOUT_RESPONSE,
        );
        let notify = endpoint(3, CharPropFlags::INDICATE);
        let first = btleplug::api::Service {
            uuid: Uuid::from_u128(1),
            primary: true,
            characteristics: [write, notify].into_iter().collect(),
        };
        let mut second = first.clone();
        second.uuid = Uuid::from_u128(4);
        let services = [first, second].into_iter().collect();
        assert!(discover_roles(&services, None, BleWriteMode::PreferResponse, None).is_err());
        let selected = discover_roles(
            &services,
            Some(Uuid::from_u128(1)),
            BleWriteMode::WithoutResponse,
            None,
        );
        assert!(
            selected.is_ok_and(|(write, notify, command, without_response)| write.uuid
                == Uuid::from_u128(2)
                && notify.uuid == Uuid::from_u128(3)
                && command
                && without_response)
        );
        let endpoints =
            BleUartCharacteristics::new(Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        assert!(
            discover_roles(
                &services,
                Some(endpoints.service),
                BleWriteMode::PreferResponse,
                Some(endpoints)
            )
            .is_ok()
        );
        assert!(
            discover_roles(
                &services,
                Some(Uuid::from_u128(99)),
                BleWriteMode::PreferResponse,
                None,
            )
            .is_err()
        );
    }
}
