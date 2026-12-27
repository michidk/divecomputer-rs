//! Transport traits that protocols are written against.
//!
//! Protocols are `async` and generic over these traits, so the same protocol code runs on
//! every backend: native serial, USB and Bluetooth stacks, and the browser's Web Serial,
//! WebUSB, WebHID and Web Bluetooth APIs. Each trait describes one kind of link; a
//! protocol asks for exactly the kind it needs. See the
//! [transport documents](https://michidk.github.io/divecomputer-rs/spec/transports/README.html).

// The traits have no `Send` bound because browser futures are not `Send`; whether to add
// `Send` variants is an open decision in ARCHITECTURE.md.
#![allow(async_fn_in_trait)]

use crate::error::invalid;
use alloc::vec::Vec;
use core::time::Duration;

use crate::Result;

/// Nordic UART Service UUID, the BLE serial carriage several families share
/// (see the specification's BLE transport document).
pub const NORDIC_UART_SERVICE: &str = "6e400001-b5a3-f393-e0a9-e50e24dcca9e";
/// Microchip transparent UART service UUID, shared by several families.
pub const MICROCHIP_UART_SERVICE: &str = "49535343-fe7d-4ae5-8fa9-9fafd205e455";
/// Microchip transparent UART host-to-device characteristic UUID.
pub const MICROCHIP_UART_WRITE: &str = "49535343-8841-43f4-a8d4-ecbe34729bb3";
/// Microchip transparent UART device-to-host notification characteristic UUID.
pub const MICROCHIP_UART_NOTIFY: &str = "49535343-1e4d-4bd9-ba61-23c647249616";

mod borrowed;
mod packet_stream;
pub use packet_stream::PacketStream;

mod serial;
pub use serial::{DataBits, FlowControl, Parity, SerialControl, SerialSettings, StopBits};

/// USB setup fields for a vendor or standard control request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ControlRequest {
    /// USB `bmRequestType` including direction, kind and recipient bits.
    pub request_type: u8,
    /// USB `bRequest`.
    pub request: u8,
    /// USB `wValue`.
    pub value: u16,
    /// USB `wIndex`.
    pub index: u16,
}

impl ControlRequest {
    /// Builds setup fields. The backend checks whether the request is supported.
    #[must_use]
    pub const fn new(request_type: u8, request: u8, value: u16, index: u16) -> Self {
        Self {
            request_type,
            request,
            value,
            index,
        }
    }
}

/// USB control writes, independent of bulk endpoints and device discovery.
#[allow(async_fn_in_trait)]
pub trait ControlTransfer {
    /// Completes a host-to-device setup and optional data stage.
    ///
    /// # Errors
    /// Rejects device-to-host requests, unsupported transfers, timeouts and backend errors.
    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<()>;
}

/// USB control input, separate from output-only command transports.
#[allow(async_fn_in_trait)]
pub trait ControlRead {
    /// Completes a device-to-host setup and copies at most `buffer.len()` bytes.
    /// Short replies are preserved. Callers validate exact register lengths.
    ///
    /// # Errors
    /// Rejects host-to-device requests, oversized buffers, timeouts and backend errors.
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize>;
}

/// USB endpoint halt clearing that resets both host and device data toggles.
#[allow(async_fn_in_trait)]
pub trait EndpointReset {
    /// Clears halt on an opened endpoint specified by its full USB address.
    /// No transfer may be pending on that endpoint. A generic control request
    /// is insufficient because it does not reset the host controller's toggle.
    ///
    /// # Errors
    /// Invalid/unopened endpoint, pending transfer or backend failure.
    async fn clear_halt(&mut self, endpoint: u8) -> Result<()>;
}

/// USB bulk input that preserves short-transfer boundaries.
#[allow(async_fn_in_trait)]
pub trait BulkTransfer {
    /// Reads one transfer into at most `buffer.len()` bytes. A short read is retained.
    /// Zero can indicate an empty USB transfer; it does not imply disconnection.
    ///
    /// # Errors
    /// Returns timeout, disconnection or backend errors.
    async fn read_bulk(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize>;
}

/// USB bulk output that completes all supplied bytes or reports an error.
#[allow(async_fn_in_trait)]
pub trait BulkWrite {
    /// Writes all bytes in one bounded transfer.
    ///
    /// # Errors
    /// Returns timeout, short-write, disconnection or backend errors.
    async fn write_bulk(&mut self, data: &[u8], timeout: Duration) -> Result<()>;
}

/// Fills a buffer from a stream. The timeout applies separately to each read.
///
/// # Errors
/// Propagates transport errors. Zero bytes before completion means disconnection;
/// a backend claiming to have read beyond the supplied buffer is a protocol error.
pub async fn read_exact(
    stream: &mut impl ByteStream,
    mut output: &mut [u8],
    timeout: Duration,
) -> Result<()> {
    while !output.is_empty() {
        let count = stream.read(output, timeout).await?;
        if count == 0 {
            return Err(crate::Error::Disconnected);
        }
        output = output
            .get_mut(count..)
            .ok_or_else(|| invalid("stream read exceeds buffer capacity"))?;
    }
    Ok(())
}

/// Reads exactly `count` bytes into a new buffer; see [`read_exact`].
///
/// # Errors
/// As [`read_exact`].
pub async fn read_vec(
    stream: &mut impl ByteStream,
    count: usize,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let mut data = alloc::vec![0; count];
    read_exact(stream, &mut data, timeout).await?;
    Ok(data)
}

/// A byte stream: serial ports, USB-serial chips, Bluetooth classic RFCOMM, or a BLE
/// GATT link that behaves like a serial line.
pub trait ByteStream {
    /// Reads at least one byte into `buf` and returns how many bytes were read.
    ///
    /// # Errors
    ///
    /// [`Error::Timeout`](crate::Error::Timeout) if no byte arrives within `timeout`, or
    /// a transport error.
    async fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize>;

    /// Writes all of `data`.
    ///
    /// # Errors
    ///
    /// A transport error if the write fails.
    async fn write(&mut self, data: &[u8]) -> Result<()>;

    /// Discards any received data that has not been read yet.
    ///
    /// # Errors
    ///
    /// A transport error if the backend cannot purge.
    async fn purge(&mut self) -> Result<()>;
}

/// A packet link that keeps message boundaries: USB HID reports, USB bulk transfers or
/// BLE characteristic writes and notifications.
pub trait PacketLink {
    /// The largest packet [`send`](Self::send) accepts, in bytes. For BLE this is the
    /// ATT MTU minus 3.
    fn max_packet_len(&self) -> usize;

    /// Sends one packet of at most [`max_packet_len`](Self::max_packet_len) bytes.
    ///
    /// # Errors
    ///
    /// A transport error if the send fails.
    async fn send(&mut self, packet: &[u8]) -> Result<()>;

    /// Receives the next packet.
    ///
    /// # Errors
    ///
    /// [`Error::Timeout`](crate::Error::Timeout) if no packet arrives within `timeout`,
    /// or a transport error.
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>>;

    /// Discards any received packets that have not been read yet.
    ///
    /// # Errors
    ///
    /// A transport error if the backend cannot purge.
    async fn purge(&mut self) -> Result<()>;
}

/// A packet link that can explicitly write without a transport acknowledgement.
/// [`PacketLink::send`] retains its host-configured write policy. A protocol
/// requiring acknowledged commands must ask its host to configure that policy.
pub trait UnacknowledgedPacketLink: PacketLink {
    /// Sends one packet without response on the same output channel.
    ///
    /// # Errors
    /// Unsupported write mode, oversized packet or transport failure.
    async fn send_without_response(&mut self, packet: &[u8]) -> Result<()>;
}

/// A packet link with a separate unacknowledged control writer.
/// Both receive characteristics feed [`PacketLink::receive`] in transport arrival
/// order. Reading the control channel separately would lose that ordering.
/// Hosts establish both subscriptions before passing this capability to a session.
pub trait AuxiliaryPacketLink: PacketLink {
    /// Sends one packet on the configured auxiliary channel without response.
    ///
    /// # Errors
    /// Returns missing-channel, capacity, interrupted-write or transport errors.
    async fn send_auxiliary(&mut self, packet: &[u8]) -> Result<()>;
}

/// Time for protocols: native timers, the browser's `setTimeout`, or a virtual clock in
/// tests.
pub trait Clock {
    /// Waits for `duration`.
    async fn sleep(&self, duration: Duration);
}

/// A clock that can measure elapsed time for one total I/O deadline.
/// Its epoch is unspecified; readings must not decrease within the process.
pub trait MonotonicClock: Clock {
    /// Returns elapsed monotonic time from an unspecified epoch.
    ///
    /// # Errors
    /// The platform supplied an invalid or unavailable clock reading.
    fn now(&self) -> Result<Duration>;
}

pub mod storage;

#[cfg(all(feature = "transport", target_arch = "wasm32", target_os = "unknown"))]
pub mod web;

/// Read-only mounted-device filesystem backend.
#[cfg(all(
    feature = "files",
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
pub mod files;

#[cfg(any(feature = "hid", feature = "hid-native"))]
pub mod hid;

/// Native device backends and a runtime-independent clock.
#[cfg(all(
    any(
        feature = "serial-native",
        feature = "hid-native",
        feature = "usb-native",
        feature = "ble-native",
        feature = "rfcomm-native"
    ),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub mod native;

#[cfg(feature = "usb-serial")]
pub mod usb_serial;

#[cfg(feature = "irda")]
pub mod irda;

#[cfg(feature = "mtp")]
pub mod mtp;

#[cfg(any(feature = "mtp", feature = "mass-storage"))]
mod bulk_input;

#[cfg(feature = "mass-storage")]
pub mod mass_storage;
