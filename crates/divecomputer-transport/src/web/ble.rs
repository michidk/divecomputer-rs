use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Duration};

use divecomputer_core::{Error, Result, transport::PacketLink};
use js_sys::{Array, Function, Promise, Uint8Array};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{
    BluetoothDevice, BluetoothRemoteGattCharacteristic, BluetoothRemoteGattServer, Event,
};

use super::{clock::sleep, js_error};

/// Web Bluetooth does not expose the negotiated MTU, so the default host limit is
/// 20 bytes (spec: BLE transport, "Web Bluetooth notes").
const MAX_PACKET_LEN: usize = 20;
const VALUE_CHANGED: &str = "characteristicvaluechanged";

/// Notifications received but not read yet, and the resolver of a pending receive.
#[derive(Default)]
struct Inbox {
    packets: VecDeque<Vec<u8>>,
    wake: Option<Function>,
}

/// [`PacketLink`] over a GATT write characteristic and a notify characteristic, using
/// Web Bluetooth.
///
/// The page obtains the [`BluetoothDevice`] with `navigator.bluetooth.requestDevice()`
/// from a user gesture and must list the service in `filters` or `optionalServices`.
/// Dropping the link stops listening and disconnects.
pub struct WebBluetoothLink {
    max_write_len: usize,
    with_response: bool,
    server: BluetoothRemoteGattServer,
    write: BluetoothRemoteGattCharacteristic,
    notify: BluetoothRemoteGattCharacteristic,
    auxiliary: Option<BluetoothRemoteGattCharacteristic>,
    inbox: Rc<RefCell<Inbox>>,
    listener: Closure<dyn FnMut(Event)>,
}

impl WebBluetoothLink {
    /// Connects to `device`, looks up the characteristics in `service` (UUIDs in
    /// lowercase 128-bit form) and enables notifications. `write` and `notify` may be the
    /// same characteristic.
    ///
    /// # Errors
    ///
    /// [`Error::Transport`] with the browser's message if connecting, the lookup or
    /// enabling notifications fails.
    pub async fn connect(
        device: &BluetoothDevice,
        service: &str,
        write: &str,
        notify: &str,
    ) -> Result<Self> {
        Self::connect_with_write_limit(device, service, write, notify, MAX_PACKET_LEN).await
    }

    /// Connects with an explicit maximum write size, from 1 through 512 bytes.
    /// Uses writes with response, allowing browser-managed GATT long writes.
    /// This is a host limit, not a claim about a negotiated ATT MTU.
    /// Use the default 20-byte limit unless the protocol requires a complete longer write.
    ///
    /// # Errors
    /// Invalid limit, connection, characteristic lookup or notification subscription.
    pub async fn connect_with_write_limit(
        device: &BluetoothDevice,
        service: &str,
        write: &str,
        notify: &str,
        max_write_len: usize,
    ) -> Result<Self> {
        Self::connect_mode(device, service, write, notify, max_write_len, true).await
    }

    /// Connects a 20-byte UART channel whose protocol requires writes without response.
    /// Notification subscription completes before this returns.
    ///
    /// # Errors
    /// Connection, characteristic lookup or notification subscription failure.
    pub async fn connect_without_response(
        device: &BluetoothDevice,
        service: &str,
        write: &str,
        notify: &str,
    ) -> Result<Self> {
        Self::connect_mode(device, service, write, notify, MAX_PACKET_LEN, false).await
    }

    async fn connect_mode(
        device: &BluetoothDevice,
        service: &str,
        write: &str,
        notify: &str,
        max_write_len: usize,
        with_response: bool,
    ) -> Result<Self> {
        if !(1..=512).contains(&max_write_len) {
            return Err(Error::Unsupported(
                "GATT write limit must be 1 through 512 bytes",
            ));
        }
        let server = device
            .gatt()
            .ok_or(Error::Unsupported("the device has no GATT server"))?;
        let server = if server.connected() {
            server
        } else {
            server.connect().await.map_err(js_error)?
        };
        let result = async {
            let service = server
                .get_primary_service_with_str(service)
                .await
                .map_err(js_error)?;
            let write = service
                .get_characteristic_with_str(write)
                .await
                .map_err(js_error)?;
            let notify = service
                .get_characteristic_with_str(notify)
                .await
                .map_err(js_error)?;
            Self::subscribe(server.clone(), write, notify, max_write_len, with_response).await
        }
        .await;
        if result.is_err() {
            server.disconnect();
        }
        result
    }

    /// Discovers one writable and one notifying or indicating characteristic.
    /// A characteristic can fulfill both roles. Multiple candidates for either
    /// role are rejected because their protocol meaning is unknown.
    /// Prefers writes with response when the selected characteristic supports both.
    /// `max_write_len` is a host limit from 1 through 512 bytes, not a negotiated MTU.
    ///
    /// # Errors
    /// Invalid limit, unavailable or ambiguous roles, connection or subscription failure.
    pub async fn discover(
        device: &BluetoothDevice,
        service: &str,
        max_write_len: usize,
    ) -> Result<Self> {
        if !(1..=512).contains(&max_write_len) {
            return Err(Error::Unsupported(
                "GATT write limit must be 1 through 512 bytes",
            ));
        }
        let server = device
            .gatt()
            .ok_or(Error::Unsupported("the device has no GATT server"))?;
        let server = if server.connected() {
            server
        } else {
            server.connect().await.map_err(js_error)?
        };
        let result = async {
            let service = server
                .get_primary_service_with_str(service)
                .await
                .map_err(js_error)?;
            let characteristics = service.get_characteristics().await.map_err(js_error)?;
            let mut write = None;
            let mut notify = None;
            for value in characteristics.iter() {
                let characteristic: BluetoothRemoteGattCharacteristic = value.unchecked_into();
                let properties = characteristic.properties();
                if properties.write() || properties.write_without_response() {
                    if write.is_some() {
                        return Err(Error::Unsupported("ambiguous GATT write characteristics"));
                    }
                    write = Some(characteristic.clone());
                }
                if properties.notify() || properties.indicate() {
                    if notify.is_some() {
                        return Err(Error::Unsupported(
                            "ambiguous GATT notification characteristics",
                        ));
                    }
                    notify = Some(characteristic);
                }
            }
            let write = write.ok_or(Error::Unsupported("no writable GATT characteristic"))?;
            let notify = notify.ok_or(Error::Unsupported("no notifying GATT characteristic"))?;
            let with_response = write.properties().write();
            Self::subscribe(server.clone(), write, notify, max_write_len, with_response).await
        }
        .await;
        if result.is_err() {
            server.disconnect();
        }
        result
    }

    /// Reads a bounded characteristic value using the connected GATT server.
    /// Services must already be permitted by the browser's device-selection request.
    /// This does not consume queued notifications.
    ///
    /// # Errors
    /// Service/characteristic lookup, read failure or a value exceeding `max_len`.
    pub async fn read_characteristic(
        &self,
        service: &str,
        characteristic: &str,
        max_len: usize,
    ) -> Result<Vec<u8>> {
        let service = self
            .server
            .get_primary_service_with_str(service)
            .await
            .map_err(js_error)?;
        let characteristic = service
            .get_characteristic_with_str(characteristic)
            .await
            .map_err(js_error)?;
        let value = characteristic.read_value().await.map_err(js_error)?;
        if value.byte_length() > max_len {
            return Err(Error::Protocol("GATT read exceeds value limit".into()));
        }
        let offset = u32::try_from(value.byte_offset())
            .map_err(|_| Error::Unsupported("GATT value offset"))?;
        let length = u32::try_from(value.byte_length())
            .map_err(|_| Error::Unsupported("GATT value length"))?;
        Ok(Uint8Array::new_with_byte_offset_and_length(&value.buffer(), offset, length).to_vec())
    }

    /// Subscribes one auxiliary control characteristic into the same ordered inbox.
    /// Notifications from both characteristics retain browser event order. Control
    /// writes use [`Self::send_auxiliary_without_response`].
    ///
    /// # Errors
    /// Duplicate setup, lookup or subscription failure. A failed subscription
    /// removes its listener; the caller must discard this link after setup errors.
    pub async fn subscribe_auxiliary(&mut self, service: &str, characteristic: &str) -> Result<()> {
        if self.auxiliary.is_some() {
            return Err(Error::Unsupported(
                "GATT auxiliary channel already subscribed",
            ));
        }
        let service = self
            .server
            .get_primary_service_with_str(service)
            .await
            .map_err(js_error)?;
        let characteristic = service
            .get_characteristic_with_str(characteristic)
            .await
            .map_err(js_error)?;
        characteristic
            .add_event_listener_with_callback(VALUE_CHANGED, self.listener.as_ref().unchecked_ref())
            .map_err(js_error)?;
        if let Err(error) = characteristic.start_notifications().await {
            let _ = characteristic.remove_event_listener_with_callback(
                VALUE_CHANGED,
                self.listener.as_ref().unchecked_ref(),
            );
            return Err(js_error(error));
        }
        self.auxiliary = Some(characteristic);
        Ok(())
    }

    /// Writes a 1..20-byte control value without response on the auxiliary channel.
    ///
    /// # Errors
    /// Missing channel, invalid size or a rejected browser write.
    pub async fn send_auxiliary_without_response(&mut self, packet: &[u8]) -> Result<()> {
        if packet.is_empty() || packet.len() > MAX_PACKET_LEN {
            return Err(Error::Unsupported(
                "GATT auxiliary control length must be 1 through 20 bytes",
            ));
        }
        self.auxiliary
            .as_ref()
            .ok_or(Error::Unsupported("GATT auxiliary channel not subscribed"))?
            .write_value_without_response_with_u8_slice(packet)
            .map_err(js_error)?
            .await
            .map_err(js_error)?;
        Ok(())
    }

    async fn subscribe(
        server: BluetoothRemoteGattServer,
        write: BluetoothRemoteGattCharacteristic,
        notify: BluetoothRemoteGattCharacteristic,
        max_write_len: usize,
        with_response: bool,
    ) -> Result<Self> {
        let inbox = Rc::new(RefCell::new(Inbox::default()));
        let listener = Closure::<dyn FnMut(Event)>::new({
            let inbox = Rc::clone(&inbox);
            move |event: Event| {
                let Some(value) = event
                    .target()
                    .and_then(|target| target.dyn_into::<BluetoothRemoteGattCharacteristic>().ok())
                    .and_then(|characteristic| characteristic.value())
                else {
                    return;
                };
                let bytes = Uint8Array::new_with_byte_offset_and_length(
                    &value.buffer(),
                    u32::try_from(value.byte_offset()).unwrap_or(0),
                    u32::try_from(value.byte_length()).unwrap_or(0),
                )
                .to_vec();
                let mut inbox = inbox.borrow_mut();
                inbox.packets.push_back(bytes);
                if let Some(wake) = inbox.wake.take() {
                    // Resolving a promise does not throw.
                    let _ = wake.call0(&wasm_bindgen::JsValue::UNDEFINED);
                }
            }
        });
        notify
            .add_event_listener_with_callback(VALUE_CHANGED, listener.as_ref().unchecked_ref())
            .map_err(js_error)?;
        if let Err(error) = notify.start_notifications().await {
            let _ = notify.remove_event_listener_with_callback(
                VALUE_CHANGED,
                listener.as_ref().unchecked_ref(),
            );
            return Err(js_error(error));
        }

        Ok(Self {
            max_write_len,
            with_response,
            server,
            write,
            notify,
            auxiliary: None,
            inbox,
            listener,
        })
    }
}

impl PacketLink for WebBluetoothLink {
    fn max_packet_len(&self) -> usize {
        self.max_write_len
    }

    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        if packet.len() > self.max_write_len {
            return Err(Error::Protocol(
                "GATT write exceeds host packet limit".into(),
            ));
        }
        let operation = if self.with_response {
            self.write.write_value_with_response_with_u8_slice(packet)
        } else {
            self.write
                .write_value_without_response_with_u8_slice(packet)
        };
        operation.map_err(js_error)?.await.map_err(js_error)?;
        Ok(())
    }

    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        if let Some(packet) = self.inbox.borrow_mut().packets.pop_front() {
            return Ok(packet);
        }
        let notified = Promise::new(&mut |resolve, _reject| {
            self.inbox.borrow_mut().wake = Some(resolve);
        });
        // Neither promise rejects; whichever settles first ends the wait.
        let _ = Promise::race(&Array::of2(&notified, &sleep(timeout))).await;
        let mut inbox = self.inbox.borrow_mut();
        inbox.wake = None;
        inbox.packets.pop_front().ok_or(Error::Timeout)
    }

    fn purge(&mut self) -> impl Future<Output = Result<()>> {
        self.inbox.borrow_mut().packets.clear();
        core::future::ready(Ok(()))
    }
}

impl Drop for WebBluetoothLink {
    fn drop(&mut self) {
        // Best effort: the page may already be disconnected.
        let _ = self.notify.remove_event_listener_with_callback(
            VALUE_CHANGED,
            self.listener.as_ref().unchecked_ref(),
        );
        if let Some(auxiliary) = &self.auxiliary {
            let _ = auxiliary.remove_event_listener_with_callback(
                VALUE_CHANGED,
                self.listener.as_ref().unchecked_ref(),
            );
        }
        self.server.disconnect();
    }
}

impl divecomputer_core::transport::UnacknowledgedPacketLink for WebBluetoothLink {
    async fn send_without_response(&mut self, packet: &[u8]) -> Result<()> {
        if packet.len() > self.max_write_len {
            return Err(Error::Protocol(
                "GATT write exceeds host packet limit".into(),
            ));
        }
        if !self.write.properties().write_without_response() {
            return Err(Error::Unsupported(
                "GATT characteristic cannot write without response",
            ));
        }
        self.write
            .write_value_without_response_with_u8_slice(packet)
            .map_err(js_error)?
            .await
            .map_err(js_error)?;
        Ok(())
    }
}

impl core::fmt::Debug for WebBluetoothLink {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WebBluetoothLink")
            .field("write", &self.write.uuid())
            .field("notify", &self.notify.uuid())
            .finish_non_exhaustive()
    }
}

impl divecomputer_core::transport::AuxiliaryPacketLink for WebBluetoothLink {
    async fn send_auxiliary(&mut self, packet: &[u8]) -> Result<()> {
        self.send_auxiliary_without_response(packet).await
    }
}
