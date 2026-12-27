//! `McLean` Extreme framed stream protocol.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/mclean-extreme.html).
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Result,
    bytes::Reader,
    dive::RawDive,
    transport::{ByteStream, Clock},
};
use alloc::vec::Vec;
use core::{ops::ControlFlow, time::Duration};
mod log;
pub use log::parse;
/// Encodes a command with an XMODEM CRC and two zero trailer bytes.
///
/// # Errors
/// Rejects payloads over 512 bytes.
pub fn encode(command: u8, payload: &[u8]) -> Result<Vec<u8>> {
    crate::frame::encode_xmodem32(command, payload, 512)
}
/// Validates a complete response frame and borrows its payload.
///
/// # Errors
/// Rejects wrong length/type/command, CRC, trailer or oversized payloads.
pub fn decode(frame: &[u8], command: u8) -> Result<&[u8]> {
    crate::frame::decode_xmodem32(frame, command, 512)
}
/// Validated device identity. Serial bytes remain opaque because their encoding is unknown.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Identity {
    /// Raw serial response, at most 512 bytes.
    pub serial: Vec<u8>,
    /// Little-endian firmware number.
    pub firmware: u32,
    /// Number of stored dives.
    pub dives: u16,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Ready,
    Failed,
}
/// Serial/SPP/UART session. The host supplies an actual transport adapter.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    state: State,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Waits 100 ms and purges pending input before the first command.
    ///
    /// # Errors
    /// Propagates transport failures.
    pub async fn connect(mut stream: S, clock: C) -> Result<Self> {
        clock.sleep(Duration::from_millis(100)).await;
        stream.purge().await?;
        Ok(Self {
            stream,
            clock,
            state: State::Ready,
        })
    }
    async fn send(&mut self, command: u8, payload: &[u8]) -> Result<()> {
        self.clock.sleep(Duration::from_millis(300)).await;
        self.stream.write(&encode(command, payload)?).await
    }
    async fn receive(&mut self, command: u8) -> Result<Vec<u8>> {
        crate::frame::read_xmodem32(&mut self.stream, command, 512).await
    }
    async fn transfer(&mut self, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.send(command, payload).await?;
        self.receive(command).await
    }
    async fn identify_inner(&mut self) -> Result<Identity> {
        let firmware = self.transfer(0xad, &[]).await?;
        if firmware.len() != 4 {
            return Err(invalid("firmware length"));
        }
        let serial = self.transfer(0x91, &[]).await?;
        let config = self.transfer(0xa0, &[]).await?;
        if config.len() != 151 || Reader::new(&config).u8(0)? != 0 {
            return Err(invalid("configuration version or length"));
        }
        Ok(Identity {
            serial,
            firmware: Reader::new(&firmware).u32_le(0)?,
            dives: Reader::new(&config).u16_le(0x19)?,
        })
    }
    /// Reads firmware, opaque serial bytes and dive count.
    ///
    /// # Errors
    /// Malformed responses poison the session until close.
    pub async fn identify(&mut self) -> Result<Identity> {
        self.ready()?;
        self.state = State::Failed;
        let identity = self.identify_inner().await?;
        self.state = State::Ready;
        Ok(identity)
    }
    fn ready(&self) -> Result<()> {
        if self.state != State::Ready {
            return Err(invalid("failed session"));
        }
        Ok(())
    }
    async fn record(&mut self, index: u16) -> Result<RawDive> {
        self.send(0xa3, &index.to_le_bytes()).await?;
        let mut data = self.receive(0xa3).await?;
        if data.len() != 94 || Reader::new(&data).u8(0)? != 0 {
            return Err(invalid("dive header version or length"));
        }
        let need = usize::from(Reader::new(&data).u16_le(0x5c)?)
            .saturating_mul(4)
            .saturating_add(94);
        let fingerprint = Reader::new(&data).slice(0x2d, 4)?.to_vec();
        while data.len() < need {
            let bytes = self.receive(0xa3).await?;
            if bytes.is_empty() || bytes.len() > need.saturating_sub(data.len()) {
                return Err(invalid("profile chunk length"));
            }
            data.extend(bytes);
        }
        Ok(RawDive::new(fingerprint, data))
    }
    /// Fetches newest-first dives, with exact fingerprint stopping and callback cancellation.
    ///
    /// # Errors
    /// Rejects non-four-byte fingerprints and protocol/transport failures. Errors poison
    /// the session; completed callbacks can still retain valid earlier dives.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        self.ready()?;
        if fingerprint.is_some_and(|v| v.len() != 4) {
            return Err(invalid("fingerprint length"));
        }
        self.state = State::Failed;
        let identity = self.identify_inner().await?;
        for index in (0..identity.dives).rev() {
            let raw = self.record(index).await?;
            if fingerprint == Some(raw.fingerprint()) || delivery.push(raw).is_break() {
                break;
            }
        }
        self.state = State::Ready;
        Ok(delivery.finish())
    }
    /// Sends the documented close command even after a failed operation.
    ///
    /// # Errors
    /// Propagates transport failures.
    pub async fn close(mut self) -> Result<S> {
        self.send(0xaa, &[]).await?;
        Ok(self.stream)
    }
}
