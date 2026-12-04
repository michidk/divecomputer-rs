//! Native control writes and bulk input, including Atomic Cobalt's USB carriage.
use core::{future::Future, pin::Pin, time::Duration};
use divecomputer_core::{
    Error, Result,
    transport::{
        BulkTransfer, BulkWrite, ControlRead, ControlRequest, ControlTransfer, EndpointReset,
    },
};
use nusb::{
    Device, Endpoint, Interface, MaybeFuture,
    transfer::{Bulk, ControlIn, ControlOut, ControlType, In, Out, Recipient, TransferError},
};
use std::sync::{Arc, Mutex};

/// OS-enumerated USB identity; pass an exact selected instance to `NativeUsbBulk::open`.
pub use nusb::DeviceInfo as UsbDeviceInfo;
type ReadTask = Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send>>;
const MAX_TRANSFER: usize = 65536;
struct State {
    endpoint: Option<Endpoint<Bulk, In>>,
    output: Option<Endpoint<Bulk, Out>>,
    interface: Option<Interface>,
    controls: Vec<(u8, Interface)>,
    device: Device,
}
impl State {
    fn control_interface(&self, recipient: Recipient, index: u16) -> Result<&Interface> {
        let additional = if recipient == Recipient::Interface {
            self.controls
                .iter()
                .find(|(number, _)| u16::from(*number) == index & 255)
                .map(|(_, interface)| interface)
        } else {
            None
        };
        additional
            .or(self.interface.as_ref())
            .ok_or(Error::Disconnected)
    }
}
/// Native USB control writes and short-transfer-preserving bulk input.
/// All blocking calls run on workers. Canceled reads retain their whole transfer.
/// Transfer errors and canceled control writes require closing and reopening.
/// Windows requires the device interface to use `WinUSB`. Kernel drivers are never
/// detached automatically. Atomic Cobalt uses configuration 1, interface 0, IN 82.
pub struct NativeUsbBulk {
    state: Arc<Mutex<State>>,
    packet_size: usize,
    read: Option<ReadTask>,
    pending: Option<Vec<u8>>,
    poisoned: bool,
}
impl NativeUsbBulk {
    /// Enumerates USB devices without opening or claiming interfaces.
    ///
    /// # Errors
    /// OS enumeration failure.
    pub async fn devices() -> Result<Vec<UsbDeviceInfo>> {
        blocking::unblock(|| {
            nusb::list_devices()
                .wait()
                .map(Iterator::collect)
                .map_err(|error| Error::Transport(error.to_string()))
        })
        .await
    }
    /// Opens an exact device and claims its interface without detaching a driver.
    /// Endpoint is the full USB IN address, including bit 7, for example 0x82.
    /// A matching active configuration is reused, which supports Windows.
    ///
    /// # Errors
    /// Invalid endpoint/configuration, permissions, busy interface or missing endpoint.
    pub async fn open(
        info: UsbDeviceInfo,
        configuration: u8,
        interface: u8,
        endpoint: u8,
    ) -> Result<Self> {
        Self::open_inner(info, configuration, interface, endpoint, None).await
    }
    /// Opens explicitly selected bulk input and output endpoints on the same interface.
    /// Addresses include the direction bit. No driver is detached automatically.
    ///
    /// # Errors
    /// Invalid addresses, permissions, busy interface or unavailable endpoints.
    pub async fn open_duplex(
        info: UsbDeviceInfo,
        configuration: u8,
        interface: u8,
        input: u8,
        output: u8,
    ) -> Result<Self> {
        if !(1..=15).contains(&output) {
            return Err(Error::Unsupported("USB bulk OUT address"));
        }
        Self::open_inner(info, configuration, interface, input, Some(output)).await
    }
    /// Endpoint packet size in bytes, used for packet-aligned receive allocations.
    #[must_use]
    pub const fn packet_size(&self) -> usize {
        self.packet_size
    }
    async fn open_inner(
        info: UsbDeviceInfo,
        configuration: u8,
        interface: u8,
        endpoint: u8,
        output: Option<u8>,
    ) -> Result<Self> {
        if configuration == 0 || !(0x81..=0x8f).contains(&endpoint) {
            return Err(Error::Unsupported("USB configuration or bulk IN address"));
        }
        let (state, packet_size) = blocking::unblock(move || {
            let device = info
                .open()
                .wait()
                .map_err(|error| Error::Transport(error.to_string()))?;
            if !device
                .active_configuration()
                .is_ok_and(|active| active.configuration_value() == configuration)
            {
                device
                    .set_configuration(configuration)
                    .wait()
                    .map_err(|error| Error::Transport(error.to_string()))?;
            }
            let interface = device
                .claim_interface(interface)
                .wait()
                .map_err(|error| Error::Transport(error.to_string()))?;
            let endpoint = interface
                .endpoint::<Bulk, In>(endpoint)
                .map_err(|error| Error::Transport(error.to_string()))?;
            let output = output
                .map(|address| interface.endpoint::<Bulk, Out>(address))
                .transpose()
                .map_err(|error| Error::Transport(error.to_string()))?;
            let packet_size = endpoint.max_packet_size();
            if packet_size == 0 || packet_size > MAX_TRANSFER {
                return Err(Error::Unsupported("USB endpoint packet size"));
            }
            Ok::<_, Error>((
                State {
                    endpoint: Some(endpoint),
                    output,
                    interface: Some(interface),
                    controls: Vec::new(),
                    device,
                },
                packet_size,
            ))
        })
        .await?;
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
            packet_size,
            read: None,
            pending: None,
            poisoned: false,
        })
    }
    /// Claims an additional communications interface for CDC ACM class requests.
    /// Call before constructing a bridge whose control interface differs from its data interface.
    /// Claimed interfaces remain owned until awaited close. Drivers are not detached.
    ///
    /// # Errors
    /// Permissions, busy interface or worker failure. An interrupted claim requires reconnecting.
    pub async fn claim_control_interface(&mut self, number: u8) -> Result<()> {
        self.ready()?;
        let state = Arc::clone(&self.state);
        self.poisoned = true;
        blocking::unblock(move || {
            let mut state = state
                .lock()
                .map_err(|_| Error::Transport("USB worker lock poisoned".into()))?;
            if !state.controls.iter().any(|(id, _)| *id == number) {
                let interface = state
                    .device
                    .claim_interface(number)
                    .wait()
                    .map_err(|error| Error::Transport(error.to_string()))?;
                state.controls.push((number, interface));
            }
            Ok(())
        })
        .await?;
        self.poisoned = false;
        Ok(())
    }
    fn ready(&self) -> Result<()> {
        if self.poisoned {
            Err(Error::Transport(
                "USB transfer failed or was interrupted; reconnect".into(),
            ))
        } else {
            Ok(())
        }
    }
    /// Waits for retained reads, drops the endpoint and releases the claimed interface.
    ///
    /// # Errors
    /// OS release or worker synchronization failure. Prior transfer errors do not prevent cleanup.
    pub async fn close(mut self) -> Result<()> {
        if let Some(read) = self.read.take() {
            let _ = read.await;
        }
        let state = Arc::clone(&self.state);
        blocking::unblock(move || {
            let mut state = state
                .lock()
                .map_err(|_| Error::Transport("USB worker lock poisoned".into()))?;
            drop(state.endpoint.take());
            drop(state.output.take());
            let primary = state.interface.take();
            let mut first_error = None;
            for interface in primary
                .into_iter()
                .chain(state.controls.drain(..).map(|(_, interface)| interface))
            {
                if let Err(error) = interface.release().wait()
                    && first_error.is_none()
                {
                    first_error = Some(Error::Transport(error.to_string()));
                }
            }
            first_error.map_or(Ok(()), Err)
        })
        .await
    }
}
impl BulkTransfer for NativeUsbBulk {
    async fn read_bulk(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        self.ready()?;
        valid_read_size(buffer.len(), self.packet_size)?;
        if self.pending.is_none() {
            if self.read.is_none() {
                let size = buffer.len();
                let state = Arc::clone(&self.state);
                self.read = Some(Box::pin(blocking::unblock(move || {
                    let mut state = state
                        .lock()
                        .map_err(|_| Error::Transport("USB worker lock poisoned".into()))?;
                    let endpoint = state.endpoint.as_mut().ok_or(Error::Disconnected)?;
                    let bytes = endpoint.allocate(size);
                    let completion = endpoint.transfer_blocking(bytes, timeout);
                    if let Err(error) = completion.status {
                        if error != TransferError::Cancelled || completion.actual_len == 0 {
                            return Err(transfer_error(error));
                        }
                    }
                    let data = completion.buffer.into_vec();
                    if data.len() != completion.actual_len || data.len() > size {
                        return Err(Error::Protocol("USB completion length mismatch".into()));
                    }
                    Ok(data)
                })));
            }
            let result = self.read.as_mut().ok_or(Error::Disconnected)?.await;
            self.read = None;
            match result {
                Ok(bytes) => self.pending = Some(bytes),
                Err(error) => {
                    self.poisoned = !matches!(error, Error::Timeout);
                    return Err(error);
                }
            }
        }
        let bytes = self.pending.as_ref().ok_or(Error::Disconnected)?;
        // A canceled receive may be resumed with a smaller buffer. Keep its transfer
        // intact and allow another receive with enough capacity rather than split it.
        let count = bytes.len();
        let output = buffer
            .get_mut(..count)
            .ok_or_else(|| Error::Protocol("USB buffer cannot hold retained transfer".into()))?;
        output.copy_from_slice(bytes);
        self.pending = None;
        Ok(count)
    }
}
impl BulkWrite for NativeUsbBulk {
    async fn write_bulk(&mut self, data: &[u8], timeout: Duration) -> Result<()> {
        self.ready()?;
        if data.len() > MAX_TRANSFER {
            return Err(Error::Unsupported("USB bulk output exceeds 65536"));
        }
        if data.is_empty() {
            return Ok(());
        }
        let data = data.to_vec();
        let state = Arc::clone(&self.state);
        self.poisoned = true;
        blocking::unblock(move || {
            let mut state = state
                .lock()
                .map_err(|_| Error::Transport("USB worker lock poisoned".into()))?;
            let endpoint = state
                .output
                .as_mut()
                .ok_or(Error::Unsupported("USB bulk OUT endpoint not opened"))?;
            let size = data.len();
            let completion = endpoint.transfer_blocking(data.into(), timeout);
            completion.status.map_err(transfer_error)?;
            if completion.actual_len != size {
                return Err(Error::Transport("USB bulk short write".into()));
            }
            Ok(())
        })
        .await?;
        self.poisoned = false;
        Ok(())
    }
}
impl ControlTransfer for NativeUsbBulk {
    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<()> {
        self.ready()?;
        let (control_type, recipient) = control_fields(request.request_type)?;
        if data.len() > usize::from(u16::MAX) {
            return Err(Error::Unsupported("USB control data exceeds u16"));
        }
        let data = data.to_vec();
        let state = Arc::clone(&self.state);
        self.poisoned = true;
        blocking::unblock(move || {
            let state = state
                .lock()
                .map_err(|_| Error::Transport("USB worker lock poisoned".into()))?;
            let interface = state.control_interface(recipient, request.index)?;
            interface
                .control_out(
                    ControlOut {
                        control_type,
                        recipient,
                        request: request.request,
                        value: request.value,
                        index: request.index,
                        data: &data,
                    },
                    timeout,
                )
                .wait()
                .map_err(transfer_error)
        })
        .await?;
        self.poisoned = false;
        Ok(())
    }
}
impl ControlRead for NativeUsbBulk {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize> {
        self.ready()?;
        let (control_type, recipient) = input_control_fields(request.request_type)?;
        let length = u16::try_from(buffer.len())
            .map_err(|_| Error::Unsupported("USB control data exceeds u16"))?;
        let state = Arc::clone(&self.state);
        self.poisoned = true;
        let data = blocking::unblock(move || {
            let state = state
                .lock()
                .map_err(|_| Error::Transport("USB worker lock poisoned".into()))?;
            state
                .control_interface(recipient, request.index)?
                .control_in(
                    ControlIn {
                        control_type,
                        recipient,
                        request: request.request,
                        value: request.value,
                        index: request.index,
                        length,
                    },
                    timeout,
                )
                .wait()
                .map_err(transfer_error)
        })
        .await?;
        let count = data.len();
        buffer
            .get_mut(..count)
            .ok_or_else(|| Error::Protocol("USB control response exceeds capacity".into()))?
            .copy_from_slice(&data);
        self.poisoned = false;
        Ok(count)
    }
}
impl EndpointReset for NativeUsbBulk {
    async fn clear_halt(&mut self, address: u8) -> Result<()> {
        self.ready()?;
        if !(1..=15).contains(&address) && !(0x81..=0x8f).contains(&address) {
            return Err(Error::Unsupported("USB endpoint address"));
        }
        if self.read.is_some() || self.pending.is_some() {
            return Err(Error::Unsupported(
                "consume pending USB input before endpoint reset",
            ));
        }
        let state = Arc::clone(&self.state);
        self.poisoned = true;
        blocking::unblock(move || {
            let mut state = state
                .lock()
                .map_err(|_| Error::Transport("USB worker lock poisoned".into()))?;
            if address & 0x80 != 0 {
                let endpoint = state
                    .endpoint
                    .as_mut()
                    .filter(|e| e.endpoint_address() == address)
                    .ok_or(Error::Unsupported("USB input endpoint not opened"))?;
                endpoint
                    .clear_halt()
                    .wait()
                    .map_err(|e| Error::Transport(e.to_string()))
            } else {
                let endpoint = state
                    .output
                    .as_mut()
                    .filter(|e| e.endpoint_address() == address)
                    .ok_or(Error::Unsupported("USB output endpoint not opened"))?;
                endpoint
                    .clear_halt()
                    .wait()
                    .map_err(|e| Error::Transport(e.to_string()))
            }
        })
        .await?;
        self.poisoned = false;
        Ok(())
    }
}

fn input_control_fields(value: u8) -> Result<(ControlType, Recipient)> {
    if value & 0x80 == 0 {
        return Err(Error::Unsupported("USB control input direction"));
    }
    control_fields(value & 0x7f)
}

fn valid_read_size(size: usize, packet_size: usize) -> Result<()> {
    if packet_size == 0
        || size == 0
        || size > MAX_TRANSFER
        || size.checked_rem(packet_size) != Some(0)
    {
        Err(Error::Unsupported(
            "USB read size must be a positive packet multiple up to 65536",
        ))
    } else {
        Ok(())
    }
}
fn control_fields(value: u8) -> Result<(ControlType, Recipient)> {
    if value & 0x80 != 0 {
        return Err(Error::Unsupported("USB control input is not a write"));
    }
    let kind = match value & 0x60 {
        0 => ControlType::Standard,
        0x20 => ControlType::Class,
        0x40 => ControlType::Vendor,
        _ => return Err(Error::Unsupported("USB reserved request type")),
    };
    let recipient = match value & 0x1f {
        0 => Recipient::Device,
        1 => Recipient::Interface,
        2 => Recipient::Endpoint,
        3 => Recipient::Other,
        _ => return Err(Error::Unsupported("USB reserved recipient")),
    };
    Ok((kind, recipient))
}
fn transfer_error(error: TransferError) -> Error {
    match error {
        TransferError::Cancelled => Error::Timeout,
        TransferError::Disconnected => Error::Disconnected,
        _ => Error::Transport(error.to_string()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_fields_preserve_direction_type_and_recipient() {
        for (kind, bits) in [
            (ControlType::Standard, 0),
            (ControlType::Class, 0x20),
            (ControlType::Vendor, 0x40),
        ] {
            for (recipient, id) in [
                (Recipient::Device, 0),
                (Recipient::Interface, 1),
                (Recipient::Endpoint, 2),
                (Recipient::Other, 3),
            ] {
                assert_eq!(control_fields(bits | id).ok(), Some((kind, recipient)));
            }
        }
        for value in [0x80, 0xc0, 0x60, 0x04, 0x5f, 0xff] {
            assert!(control_fields(value).is_err());
        }
    }
    #[test]
    fn control_input_rejects_output_and_reserved_setup_fields() {
        assert_eq!(
            input_control_fields(0xc0).ok(),
            Some((ControlType::Vendor, Recipient::Device))
        );
        assert_eq!(
            input_control_fields(0xa1).ok(),
            Some((ControlType::Class, Recipient::Interface))
        );
        for value in [0, 0x40, 0x61, 0xe0, 0x84, 0xff] {
            assert!(input_control_fields(value).is_err());
        }
    }
    #[test]
    fn bulk_allocations_are_bounded_and_never_round_up() {
        for size in [64, 512, 4096, 65536] {
            assert!(valid_read_size(size, 64).is_ok());
        }
        for size in [0, 1, 63, 65, 65537, usize::MAX] {
            assert!(valid_read_size(size, 64).is_err());
        }
        assert!(valid_read_size(64, 0).is_err());
    }
    #[test]
    fn transfer_errors_remain_distinguishable() {
        assert!(matches!(
            transfer_error(TransferError::Cancelled),
            Error::Timeout
        ));
        assert!(matches!(
            transfer_error(TransferError::Disconnected),
            Error::Disconnected
        ));
        assert!(matches!(
            transfer_error(TransferError::Stall),
            Error::Transport(_)
        ));
    }
}
