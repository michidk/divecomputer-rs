//! `ReefNet` Sensus serial sessions and pure record parsing.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/reefnet-sensus.html).

use alloc::{format, vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    checksum::{CRC_16_IBM_3740, Sum16},
    dive::RawDive,
    transport::{ByteStream, Clock, SerialControl, SerialSettings, read_exact},
};

mod log;
pub use log::{ParseOptions, extract, parse};

/// Three incompatible Sensus wire formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Original silver Sensus, sum16 memory dump.
    Original,
    /// Sensus Pro, packed depth/temperature words.
    Pro,
    /// Sensus Ultra, prompted paged memory.
    Ultra,
}
impl Model {
    const fn memory_size(self) -> usize {
        match self {
            Self::Original => 32_768,
            Self::Pro => 56_320,
            Self::Ultra => 2_080_768,
        }
    }
}
/// Handshake identity and clock needed to date downloaded records.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Identity {
    /// Wire format.
    pub model: Model,
    /// Firmware byte reported by the device.
    pub firmware: u8,
    /// Engraved serial number.
    pub serial: u16,
    /// Free-running device clock, seconds.
    pub device_seconds: u32,
}
impl Identity {
    /// Restores handshake fields saved with a raw backup. No device I/O is performed.
    #[must_use]
    pub const fn new(model: Model, firmware: u8, serial: u16, device_seconds: u32) -> Self {
        Self {
            model,
            firmware,
            serial,
            device_seconds,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Waiting,
    Finished,
    Failed,
}
/// One wake-up and download. Reconnect for another command after completion or failure.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    identity: Identity,
    state: State,
}

fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Sensus: {message}"))
}
const TIMEOUT: Duration = Duration::from_secs(3);

fn check_crc(data: &[u8]) -> Result<()> {
    let end = data
        .len()
        .checked_sub(2)
        .ok_or_else(|| invalid("CRC packet length"))?;
    let r = Reader::new(data);
    if CRC_16_IBM_3740.checksum(r.slice(0, end)?) != r.u16_le(end)? {
        return Err(invalid("CRC-16/IBM-3740 mismatch"));
    }
    Ok(())
}
fn identity(data: &[u8], model: Model) -> Result<Identity> {
    let r = Reader::new(data);
    let (firmware, serial, device_seconds) = match model {
        Model::Original => {
            if r.slice(0, 3)? != b"OK1" {
                return Err(invalid("original handshake product"));
            }
            (r.u8(3)?, r.u16_le(6)?, r.u32_le(8)?)
        }
        Model::Pro => {
            check_crc(data)?;
            if r.u8(0)? != 2 {
                return Err(invalid("Pro handshake product"));
            }
            (r.u8(1)?, r.u16_le(4)?, r.u32_le(6)?)
        }
        Model::Ultra => {
            check_crc(data)?;
            if r.u8(1)? != 3 || r.u8(0)? == 0 {
                return Err(invalid("Ultra handshake version"));
            }
            (r.u8(0)?, r.u16_le(2)?, r.u32_le(4)?)
        }
    };
    Ok(Identity {
        model,
        firmware,
        serial,
        device_seconds,
    })
}

impl<S: SerialControl, C: Clock> Session<S, C> {
    /// Configures 8N1, wakes the specified variant and validates its handshake.
    /// The original uses the vendor's `00` wake byte. Pro uses repeated zero bytes.
    ///
    /// # Errors
    /// Returns invalid identity/checksum, unsupported line settings or transport errors.
    pub async fn open(mut stream: S, clock: C, model: Model) -> Result<Self> {
        stream
            .configure(SerialSettings::new(if model == Model::Ultra {
                115_200
            } else {
                19_200
            })?)
            .await?;
        stream.purge().await?;
        let length = if model == Model::Ultra { 26 } else { 12 };
        let mut response = vec![0; length];
        let attempts: u8 = if model == Model::Ultra { 3 } else { 20 };
        for attempt in 0..attempts {
            if model != Model::Ultra {
                stream.write(&[0]).await?;
            }
            // Retry only before the first byte: a partial handshake cannot be spliced.
            match read_exact(
                &mut stream,
                response
                    .get_mut(..1)
                    .ok_or_else(|| invalid("handshake buffer"))?,
                Duration::from_millis(100),
            )
            .await
            {
                Err(Error::Timeout) if attempt < attempts.saturating_sub(1) => {
                    clock.sleep(Duration::from_millis(100)).await;
                    continue;
                }
                result => result?,
            }
            read_exact(
                &mut stream,
                response
                    .get_mut(1..)
                    .ok_or_else(|| invalid("handshake buffer"))?,
                TIMEOUT,
            )
            .await?;
            match identity(&response, model) {
                Ok(identity) => {
                    return Ok(Self {
                        stream,
                        clock,
                        identity,
                        state: State::Waiting,
                    });
                }
                Err(_) if model == Model::Ultra && attempt < attempts.saturating_sub(1) => {
                    clock.sleep(Duration::from_millis(250)).await;
                    stream.purge().await?;
                }
                Err(error) => {
                    if model == Model::Original {
                        clock.sleep(Duration::from_millis(10)).await;
                        stream.write(&[0]).await?;
                    }
                    return Err(error);
                }
            }
        }
        Err(Error::Timeout)
    }
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Returns the validated handshake without sending another command.
    #[must_use]
    pub const fn identity(&self) -> Identity {
        self.identity
    }
    async fn prompted(&mut self, value: u8) -> Result<()> {
        let mut prompt = [0];
        read_exact(&mut self.stream, &mut prompt, TIMEOUT).await?;
        if prompt != [0xa5] {
            return Err(invalid("Ultra prompt"));
        }
        self.stream.write(&[value]).await
    }
    async fn memory(&mut self) -> Result<Vec<u8>> {
        self.clock.sleep(Duration::from_millis(10)).await;
        match self.identity.model {
            Model::Original => {
                self.stream.write(&[0x40]).await?;
                let mut packet = vec![0; 32_777];
                read_exact(&mut self.stream, &mut packet, TIMEOUT).await?;
                let r = Reader::new(&packet);
                let data = r.slice(4, 32_768)?;
                if r.slice(0, 4)? != b"DATA" || r.slice(32_774, 3)? != b"END" {
                    return Err(invalid("dump literals"));
                }
                if Sum16::of(data).value() != r.u16_le(32_772)? {
                    return Err(invalid("dump sum16"));
                }
                Ok(data.to_vec())
            }
            Model::Pro => {
                self.stream.write(&[0xb4]).await?;
                let mut packet = vec![0; 56_322];
                read_exact(&mut self.stream, &mut packet, TIMEOUT).await?;
                check_crc(&packet)?;
                packet.truncate(56_320);
                Ok(packet)
            }
            Model::Ultra => Err(invalid("Ultra requires the paged download path")),
        }
    }
    async fn ultra_download(
        &mut self,
        known: Option<u32>,
        cancelled: &mut impl FnMut() -> bool,
        callback: &mut impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        if cancelled() {
            return Ok(());
        }
        self.prompted(0x21).await?;
        if cancelled() {
            return Ok(());
        }
        self.prompted(0xb4).await?;
        let mut memory = vec![0xff; self.identity.model.memory_size()];
        let mut scan = log::ReverseScan::new(memory.len(), Model::Ultra);
        for page in 0u16..4064 {
            if cancelled() {
                break;
            }
            let mut packet = [0; 516];
            let mut valid = false;
            for retry in 0..3 {
                if cancelled() {
                    return Ok(());
                }
                read_exact(&mut self.stream, &mut packet, TIMEOUT).await?;
                let r = Reader::new(&packet);
                if r.u16_le(0)? != page {
                    return Err(invalid("Ultra page sequence"));
                }
                if CRC_16_IBM_3740.checksum(r.slice(2, 512)?) == r.u16_le(514)? {
                    valid = true;
                    break;
                }
                if retry < 2 {
                    if cancelled() {
                        return Ok(());
                    }
                    self.prompted(0).await?;
                }
            }
            if !valid {
                return Err(invalid("Ultra page CRC retry limit"));
            }
            let data = Reader::new(&packet).slice(2, 512)?;
            let erased = page > 0 && data.iter().all(|b| *b == 0xff);
            let offset = memory
                .len()
                .checked_sub(usize::from(page).saturating_add(1).saturating_mul(512))
                .ok_or_else(|| invalid("page offset"))?;
            memory
                .get_mut(offset..offset.saturating_add(512))
                .ok_or_else(|| invalid("page bounds"))?
                .copy_from_slice(data);
            let mut stopped = false;
            let _ = scan.advance(&memory, offset, |record| {
                if cancelled() {
                    stopped = true;
                    return ControlFlow::Break(());
                }
                let timestamp = record
                    .fingerprint()
                    .get(..4)
                    .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                    .map(u32::from_le_bytes);
                if timestamp.is_some_and(|timestamp| known.is_some_and(|known| timestamp <= known))
                    || callback(record).is_break()
                {
                    stopped = true;
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            })?;
            if stopped || erased || cancelled() {
                break;
            }
            if page < 4063 {
                self.prompted(0xa5).await?;
            }
        }
        Ok(())
    }
    /// Downloads validated memory and emits complete dives newest first.
    /// A four-byte timestamp fingerprint stops at that timestamp or any older dive.
    /// Ultra stops at an erased page; callback cancellation prevents further callbacks.
    ///
    /// # Errors
    /// Rejects reused sessions, malformed replies and fingerprints of other lengths.
    /// Any download error poisons the session. Ultra emits complete records as pages
    /// arrive and stops acknowledging pages on a fingerprint or consumer break.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        callback: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        self.download_with_cancel(fingerprint, || false, callback)
            .await
    }
    /// Downloads with cancellation before commands, page reads and record callbacks.
    /// Ultra aborts by withholding the next page acknowledgment. Original/Pro can
    /// stop delivery after their full-memory transfer, which has no page flow control.
    ///
    /// # Errors
    /// The same state, fingerprint, framing and transport errors as [`Self::download`].
    pub async fn download_with_cancel(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut cancelled: impl FnMut() -> bool,
        mut callback: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        if self.state != State::Waiting {
            return Err(invalid("session is not awaiting a command"));
        }
        let known = match fingerprint {
            Some(bytes) => Some(Reader::new(bytes).field::<4>(0).and_then(|v| {
                if bytes.len() == 4 {
                    Ok(u32::from_le_bytes(v))
                } else {
                    Err(invalid("fingerprint length"))
                }
            })?),
            None => None,
        };
        if cancelled() {
            return Ok(());
        }
        self.state = State::Failed;
        if self.identity.model == Model::Ultra {
            self.clock.sleep(Duration::from_millis(10)).await;
            self.ultra_download(known, &mut cancelled, &mut callback)
                .await?;
            self.state = State::Finished;
            return Ok(());
        }
        let memory = self.memory().await?;
        for record in extract(&memory, self.identity.model)? {
            if cancelled() {
                break;
            }
            let timestamp = u32::from_le_bytes(Reader::new(record.fingerprint()).field(0)?);
            if known.is_some_and(|value| timestamp <= value) {
                break;
            }
            if callback(record).is_break() {
                break;
            }
        }
        self.state = State::Finished;
        Ok(())
    }
    /// Cancels a waiting original Sensus before returning the link.
    /// Other variants sleep when their command/prompt timeout elapses.
    ///
    /// # Errors
    /// Returns a transport failure when sending the original's required cancel byte.
    pub async fn close(mut self) -> Result<S> {
        if self.identity.model == Model::Original && self.state == State::Waiting {
            self.clock.sleep(Duration::from_millis(10)).await;
            self.stream.write(&[0]).await?;
        }
        Ok(self.stream)
    }
}
