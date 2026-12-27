//! USB `IrDA` bridge carriage from the [transport specification](https://michidk.github.io/divecomputer-rs/spec/transports/irda.html).
//! The caller verifies the exact device, class descriptor, endpoints and receive
//! capacity. These adapters do not infer a USB identity.
//! Bulk timeouts must leave the underlying input reusable, as native USB does.
//! The current `WebUSB` backend closes on timeout and cannot perform idle discovery.
use crate::error::invalid;
use crate::{
    Error, Result,
    irda::link::Physical,
    transport::{BulkTransfer, BulkWrite, MonotonicClock, PacketLink},
};
use core::time::Duration;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// Explicit USB bridge framing, selected from the device descriptor and host policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Header {
    /// Standard one-byte USB `IrDA` class header. The dongle checks and removes FCS.
    Standard,
    /// Provisional `STIr421x` three-byte header and two-stage speed requests.
    /// This route is single-source and requires captured-device confirmation.
    Stir421xExperimental,
}
impl Header {
    fn length(self) -> usize {
        match self {
            Self::Standard => 1,
            Self::Stir421xExperimental => 3,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Unconfigured,
    Ready,
    Interrupted,
}
/// Checked `IrLAP` packets over a duplex USB `IrDA` bridge.
/// Use a borrowed USB backend to retain awaited cleanup after errors. Interrupted
/// writes, settings changes and receive calls require reconstructing the adapter.
/// A completed input timeout permits retry only when the USB backend permits it.
pub struct ClassBridge<L, C> {
    link: L,
    clock: C,
    header: Header,
    maximum: usize,
    allocation: usize,
    baud: u32,
    state: State,
}
impl<L, C> ClassBridge<L, C> {
    /// Constructs an unconfigured bridge. `maximum` is the maximum `IrLAP` frame
    /// length, excluding the USB header, from 66 through 4096 bytes. `packet_size`
    /// is the actual bulk IN packet size from 1 through 1024. The receive allocation
    /// rounds up to a whole USB packet and remains at most 5120 bytes.
    ///
    /// # Errors
    /// Invalid frame or packet limits, before USB I/O.
    pub fn new(
        link: L,
        clock: C,
        header: Header,
        maximum: usize,
        packet_size: usize,
    ) -> Result<Self> {
        if !(66..=4096).contains(&maximum) || !(1..=1024).contains(&packet_size) {
            return Err(Error::Unsupported("IrDA USB frame or packet size"));
        }
        let size = maximum.checked_add(header.length()).ok_or_else(malformed)?;
        let allocation = size
            .div_ceil(packet_size)
            .checked_mul(packet_size)
            .ok_or_else(malformed)?;
        Ok(Self {
            link,
            clock,
            header,
            maximum,
            allocation,
            baud: 0,
            state: State::Unconfigured,
        })
    }
    /// Returns the USB backend for awaited interface release and device close.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.link
    }
    fn ready(&self) -> Result<()> {
        match self.state {
            State::Ready => Ok(()),
            State::Unconfigured => Err(Error::Unsupported("configure IrDA USB before use")),
            State::Interrupted => Err(Error::Transport(
                "IrDA USB operation failed or was interrupted; reconnect".into(),
            )),
        }
    }
}
fn malformed() -> Error {
    invalid("IrDA USB bridge header or frame length")
}
fn speed(baud: u32) -> Result<u8> {
    match baud {
        2400 => Ok(1),
        9600 => Ok(2),
        19200 => Ok(3),
        38400 => Ok(4),
        57600 => Ok(5),
        115_200 => Ok(6),
        576_000 => Ok(7),
        1_152_000 => Ok(8),
        4_000_000 => Ok(9),
        _ => Err(Error::Unsupported("IrDA USB baud rate")),
    }
}
fn bofs(count: u8) -> Result<u8> {
    // Round up when the bridge cannot express the exact number of extra BOFs.
    match count {
        0 => Ok(8),
        1 => Ok(7),
        2 => Ok(6),
        3 => Ok(5),
        4..=6 => Ok(4),
        7..=12 => Ok(3),
        13..=24 => Ok(2),
        25..=48 => Ok(1),
        _ => Err(Error::Unsupported("IrDA USB extra BOFs")),
    }
}
impl<L: BulkTransfer + BulkWrite, C: MonotonicClock> Physical for ClassBridge<L, C> {
    async fn configure(&mut self, baud: u32, extra_bofs: u8) -> Result<()> {
        if self.state == State::Interrupted {
            return Err(Error::Transport(
                "IrDA USB adapter requires reconnect".into(),
            ));
        }
        let speed = speed(baud)?;
        let bofs = bofs(extra_bofs)?;
        if self.header == Header::Stir421xExperimental
            && !matches!((baud, extra_bofs), (9600, 11) | (115_200, 0))
        {
            return Err(Error::Unsupported("provisional STIr421x operating mode"));
        }
        self.state = State::Interrupted;
        match self.header {
            Header::Standard => {
                self.link
                    .write_bulk(&[(bofs << 4) | speed], IO_TIMEOUT)
                    .await?;
            }
            Header::Stir421xExperimental => {
                self.link.write_bulk(&[speed, 0, 0], IO_TIMEOUT).await?;
                self.link
                    .write_bulk(
                        &[
                            if baud == 115_200 {
                                0x70 | speed
                            } else {
                                0x30 | speed
                            },
                            0,
                            0,
                        ],
                        IO_TIMEOUT,
                    )
                    .await?;
            }
        }
        self.baud = baud;
        self.state = State::Ready;
        Ok(())
    }
}
impl<L: BulkTransfer + BulkWrite, C: MonotonicClock> PacketLink for ClassBridge<L, C> {
    fn max_packet_len(&self) -> usize {
        self.maximum
    }
    async fn send(&mut self, frame: &[u8]) -> Result<()> {
        self.ready()?;
        if !(2..=self.maximum).contains(&frame.len()) {
            return Err(malformed());
        }
        let mut data = vec![0; self.header.length()];
        if self.header == Header::Stir421xExperimental && self.baud == 115_200 {
            *data.get_mut(2).ok_or_else(malformed)? = 4;
        }
        data.extend(frame);
        self.state = State::Interrupted;
        self.link.write_bulk(&data, IO_TIMEOUT).await?;
        self.state = State::Ready;
        Ok(())
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.ready()?;
        let deadline = self
            .clock
            .now()?
            .checked_add(timeout)
            .ok_or_else(malformed)?;
        let mut raw = vec![0; self.allocation];
        for _ in 0..64 {
            let wait = deadline.saturating_sub(self.clock.now()?);
            if wait.is_zero() {
                return Err(Error::Timeout);
            }
            self.state = State::Interrupted;
            let count = match self.link.read_bulk(&mut raw, wait).await {
                Ok(count) => count,
                Err(Error::Timeout) => {
                    self.state = State::Ready;
                    return Err(Error::Timeout);
                }
                Err(e) => return Err(e),
            };
            let packet = raw.get(..count).ok_or_else(malformed)?;
            if packet.is_empty() {
                self.state = State::Ready;
                continue;
            }
            let frame = packet.get(self.header.length()..).ok_or_else(malformed)?;
            if frame.len() > self.maximum || frame.len() == 1 {
                return Err(malformed());
            }
            self.state = State::Ready;
            if !frame.is_empty() {
                return Ok(frame.to_vec());
            }
        }
        self.state = State::Interrupted;
        Err(malformed())
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        self.state = State::Interrupted;
        let mut raw = vec![0; self.allocation];
        for _ in 0..32 {
            match self
                .link
                .read_bulk(&mut raw, Duration::from_millis(1))
                .await
            {
                Ok(0) | Err(Error::Timeout) => {
                    self.state = State::Ready;
                    return Ok(());
                }
                Ok(count) if count <= raw.len() => {}
                Ok(_) => return Err(malformed()),
                Err(e) => return Err(e),
            }
        }
        Err(invalid("IrDA USB purge did not become idle"))
    }
}

#[cfg(test)]
mod tests;

mod raw;
pub use raw::{RawSir, Stir4200};
