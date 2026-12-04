//! WebUSB vendor control writes and bulk input, preserving short transfers.
use super::{clock::sleep, js_error};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    transport::{
        BulkTransfer, BulkWrite, ControlRead, ControlRequest, ControlTransfer, EndpointReset,
    },
};
use js_sys::{Array, Promise, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    UsbControlTransferParameters, UsbDevice, UsbDirection, UsbInTransferResult,
    UsbOutTransferResult, UsbRecipient, UsbRequestType, UsbTransferStatus,
};

/// A claimed USB interface and an explicitly selected bulk input endpoint.
/// Call [`Self::close`] to await interface release and device close.
/// A timed-out transfer closes the device before returning, preventing session reuse.
pub struct WebUsbBulk {
    device: UsbDevice,
    interface: u8,
    endpoint: u8,
    output: Option<u8>,
    claimed: bool,
    closed: bool,
    interrupted: bool,
}
impl WebUsbBulk {
    /// Opens a browser-selected device, selects `configuration` and claims `interface`.
    /// `endpoint` is the input endpoint number without bit 7, from 1 through 15.
    /// The caller validates USB identity and chooses the documented interface and endpoint.
    ///
    /// # Errors
    /// Invalid configuration/endpoint or browser open/configuration/claim failure.
    /// Configuration and claim errors close the device before returning.
    pub async fn open(
        device: UsbDevice,
        configuration: u8,
        interface: u8,
        endpoint: u8,
    ) -> Result<Self> {
        if configuration == 0 || !(1..=15).contains(&endpoint) {
            return Err(Error::Unsupported("USB configuration or bulk endpoint"));
        }
        if !device.opened() {
            device.open().await.map_err(js_error)?;
        }
        let result = async {
            if device
                .configuration()
                .is_none_or(|current| current.configuration_value() != configuration)
            {
                device
                    .select_configuration(configuration)
                    .await
                    .map_err(js_error)?;
            }
            device.claim_interface(interface).await.map_err(js_error)?;
            Ok(())
        }
        .await;
        if let Err(error) = result {
            let _ = device.close().await;
            return Err(error);
        }
        Ok(Self {
            device,
            interface,
            endpoint,
            output: None,
            claimed: true,
            closed: false,
            interrupted: false,
        })
    }

    /// Claims one interface with explicitly selected bulk input and output endpoints.
    /// Endpoint numbers omit bit 7 and must be from 1 through 15.
    ///
    /// # Errors
    /// Invalid endpoint/configuration or browser open/claim failure.
    pub async fn open_duplex(
        device: UsbDevice,
        configuration: u8,
        interface: u8,
        input: u8,
        output: u8,
    ) -> Result<Self> {
        if !(1..=15).contains(&output) {
            return Err(Error::Unsupported("USB bulk OUT endpoint"));
        }
        let mut link = Self::open(device, configuration, interface, input).await?;
        link.output = Some(output);
        Ok(link)
    }

    /// Releases the interface and closes the device, even when release fails.
    /// Safe to retry after a transfer timeout has already closed it.
    ///
    /// # Errors
    /// Browser interface release or device close failure.
    pub async fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        let released = if self.claimed {
            self.device
                .release_interface(self.interface)
                .await
                .map(|_| ())
                .map_err(js_error)
        } else {
            Ok(())
        };
        self.claimed = false;
        let closed = self.device.close().await.map_err(js_error);
        self.closed = closed.is_ok();
        released?;
        closed?;
        Ok(())
    }

    async fn wait(&mut self, operation: JsValue, timeout: Duration) -> Result<JsValue> {
        let result = Promise::race(&Array::of2(&operation, &sleep(timeout))).await;
        match result {
            Ok(value) if !value.is_undefined() => Ok(value),
            other => {
                // WebUSB has no per-transfer cancellation. Closing cancels pending I/O.
                let closed = self.device.close().await;
                self.closed = closed.is_ok();
                self.claimed = false;
                match other {
                    Ok(_) => Err(Error::Timeout),
                    Err(error) => Err(js_error(error)),
                }
            }
        }
    }
    fn ready(&self) -> Result<()> {
        if self.closed || !self.claimed {
            Err(Error::Disconnected)
        } else if self.interrupted {
            Err(Error::Transport(
                "USB operation failed or was interrupted; reconnect".into(),
            ))
        } else {
            Ok(())
        }
    }
}
impl ControlTransfer for WebUsbBulk {
    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<()> {
        self.ready()?;
        if request.request_type & 0x80 != 0 {
            return Err(Error::Unsupported("USB control_out direction"));
        }
        if data.len() > usize::from(u16::MAX) {
            return Err(Error::Unsupported("USB control data exceeds u16"));
        }
        let setup = control_setup(request)?;
        self.interrupted = true;
        let operation = self
            .device
            .control_transfer_out_with_u8_array(&setup, &Uint8Array::from(data))
            .map_err(js_error)?;
        let result: UsbOutTransferResult =
            self.wait(operation.into(), timeout).await?.unchecked_into();
        if result.status() != UsbTransferStatus::Ok
            || usize::try_from(result.bytes_written()).ok() != Some(data.len())
        {
            return Err(Error::Transport(
                "USB control transfer status or written length".into(),
            ));
        }
        self.interrupted = false;
        Ok(())
    }
}
impl ControlRead for WebUsbBulk {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize> {
        self.ready()?;
        if request.request_type & 0x80 == 0 {
            return Err(Error::Unsupported("USB control_in direction"));
        }
        let length = u16::try_from(buffer.len())
            .map_err(|_| Error::Unsupported("USB control data exceeds u16"))?;
        let setup = control_setup(request)?;
        self.interrupted = true;
        let operation = self.device.control_transfer_in(&setup, length);
        let result: UsbInTransferResult =
            self.wait(operation.into(), timeout).await?.unchecked_into();
        let count = copy_input(&result, buffer)?;
        self.interrupted = false;
        Ok(count)
    }
}

impl BulkWrite for WebUsbBulk {
    async fn write_bulk(&mut self, data: &[u8], timeout: Duration) -> Result<()> {
        self.ready()?;
        let endpoint = self
            .output
            .ok_or(Error::Unsupported("USB bulk OUT endpoint not opened"))?;
        if data.len() > 65536 {
            return Err(Error::Unsupported("USB bulk output exceeds 65536"));
        }
        if data.is_empty() {
            return Ok(());
        }
        self.interrupted = true;
        let operation = self
            .device
            .transfer_out_with_u8_array(endpoint, &Uint8Array::from(data))
            .map_err(js_error)?;
        let result: UsbOutTransferResult =
            self.wait(operation.into(), timeout).await?.unchecked_into();
        if result.status() != UsbTransferStatus::Ok
            || usize::try_from(result.bytes_written()).ok() != Some(data.len())
        {
            let _ = self.close().await;
            return Err(Error::Transport(
                "USB bulk output status or short write".into(),
            ));
        }
        self.interrupted = false;
        Ok(())
    }
}
impl BulkTransfer for WebUsbBulk {
    async fn read_bulk(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        self.ready()?;
        let length = u32::try_from(buffer.len())
            .ok()
            .filter(|length| (1..=16_777_216).contains(length))
            .ok_or(Error::Unsupported("USB bulk read capacity"))?;
        self.interrupted = true;
        let operation = self.device.transfer_in(self.endpoint, length);
        let result: UsbInTransferResult =
            self.wait(operation.into(), timeout).await?.unchecked_into();
        let count = copy_input(&result, buffer)?;
        self.interrupted = false;
        Ok(count)
    }
}
impl EndpointReset for WebUsbBulk {
    async fn clear_halt(&mut self, address: u8) -> Result<()> {
        self.ready()?;
        let (direction, endpoint) = if address == self.endpoint | 0x80 {
            (UsbDirection::In, self.endpoint)
        } else if self.output == Some(address) {
            (UsbDirection::Out, address)
        } else {
            return Err(Error::Unsupported("USB endpoint not opened"));
        };
        self.interrupted = true;
        let operation = self.device.clear_halt(direction, endpoint);
        // Wrapping a void result in an array distinguishes it from the timeout sentinel.
        self.wait(
            Promise::all(&Array::of1(&operation)).into(),
            Duration::from_secs(2),
        )
        .await?;
        self.interrupted = false;
        Ok(())
    }
}

fn copy_input(result: &UsbInTransferResult, buffer: &mut [u8]) -> Result<usize> {
    if result.status() != UsbTransferStatus::Ok {
        return Err(Error::Transport("USB input transfer status".into()));
    }
    let value = result
        .data()
        .ok_or_else(|| Error::Transport("USB input response has no data".into()))?;
    let length = value.byte_length();
    let output = buffer
        .get_mut(..length)
        .ok_or_else(|| Error::Protocol("USB input response exceeds capacity".into()))?;
    let offset = u32::try_from(value.byte_offset())
        .map_err(|_| Error::Unsupported("USB input data offset"))?;
    let length = u32::try_from(length).map_err(|_| Error::Unsupported("USB input data length"))?;
    Uint8Array::new_with_byte_offset_and_length(&value.buffer(), offset, length).copy_to(output);
    Ok(output.len())
}

fn control_setup(request: ControlRequest) -> Result<UsbControlTransferParameters> {
    let kind = match request.request_type & 0x60 {
        0 => UsbRequestType::Standard,
        0x20 => UsbRequestType::Class,
        0x40 => UsbRequestType::Vendor,
        _ => return Err(Error::Unsupported("USB reserved request type")),
    };
    let recipient = match request.request_type & 0x1f {
        0 => UsbRecipient::Device,
        1 => UsbRecipient::Interface,
        2 => UsbRecipient::Endpoint,
        3 => UsbRecipient::Other,
        _ => return Err(Error::Unsupported("USB reserved recipient")),
    };
    Ok(UsbControlTransferParameters::new(
        request.index,
        recipient,
        request.request,
        kind,
        request.value,
    ))
}

impl Drop for WebUsbBulk {
    fn drop(&mut self) {
        if !self.closed {
            // Explicit close awaits completion; Drop can only start best-effort cleanup.
            let _ = self.device.close();
        }
    }
}
