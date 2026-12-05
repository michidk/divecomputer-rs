//! Seac Action, Screen and Tablet sessions over serial or documented BLE streams.
//! Source: <https://michidk.github.io/divecomputer-rs/spec/families/seac-screen.html>.
#![forbid(unsafe_code)]
mod log;
mod wire;
use alloc::{format, vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    dive::RawDive,
    ring::Ring,
    transport::{ByteStream, Clock, SerialControl, SerialSettings, read_exact},
};
pub use log::parse;
pub use wire::{BleStream, decode_response, encode_request};
fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Seac: {message}"))
}
/// Tablet's documented service. Characteristic IDs are unknown.
pub const SERVICE_UUID: &str = "84968ffe-d26d-478a-b953-5010bcf58bca";
/// Selects response timeout; BLE streams use six seconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Carriage {
    /// Serial at 115200 8N1 with no flow control.
    Serial,
    /// Tablet BLE notifications concatenated by [`BleStream`].
    Ble,
}
/// Device information from CRC-checked hardware/software responses.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// 1 Action, 2 Screen or 16 Tablet.
    pub model: u32,
    /// Device serial number.
    pub serial: u32,
    /// Raw firmware version.
    pub firmware: u32,
}
impl Identity {
    fn ring(&self) -> Result<Ring> {
        if self.model == 16 {
            Ring::new(0x000a_0000, 0x0040_0000)
        } else {
            Ring::new(0x0001_0000, 0x0020_0000)
        }
    }
    fn base(&self) -> u16 {
        if self.model == 16 { 0x1850 } else { 0x1840 }
    }
}
/// Download termination reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DownloadOutcome {
    /// All available new dives delivered.
    Complete,
    /// Cancellation checked between memory requests.
    Cancelled,
    /// Consumer stopped delivery.
    Stopped,
}
/// A sequential stream session with bounded frames and explicit timeouts.
pub struct Screen<S, C> {
    stream: S,
    clock: C,
    carriage: Carriage,
    identity: Option<Identity>,
}
impl<S: ByteStream, C: Clock> Screen<S, C> {
    /// Waits 100 ms, flushes input and sends wake-up. Wake-up errors are ignored as specified.
    /// # Errors
    /// Input purge failure.
    pub async fn connect(mut stream: S, clock: C, carriage: Carriage) -> Result<Self> {
        clock.sleep(Duration::from_millis(100)).await;
        stream.purge().await?;
        let _ = stream.write(&[0x61]).await;
        Ok(Self {
            stream,
            clock,
            carriage,
            identity: None,
        })
    }
    fn timeout(&self) -> Duration {
        Duration::from_secs(if self.carriage == Carriage::Ble { 6 } else { 1 })
    }
    async fn response(&mut self, command: u16, expected: usize) -> Result<Vec<u8>> {
        let timeout = self.timeout();
        let mut start = [0];
        let mut found = false;
        for _ in 0..4096 {
            read_exact(&mut self.stream, &mut start, timeout).await?;
            if start == [0x55] {
                found = true;
                break;
            }
        }
        if !found {
            return Err(invalid("response sync byte absent"));
        }
        let mut length = [0; 2];
        read_exact(&mut self.stream, &mut length, timeout).await?;
        let count = usize::from(u16::from_be_bytes(length));
        if !(7..=2055).contains(&count) {
            return Err(invalid("response frame length"));
        }
        let mut frame = vec![0x55];
        frame.extend(length);
        let mut rest = vec![0; count.saturating_sub(2)];
        read_exact(&mut self.stream, &mut rest, timeout).await?;
        frame.extend(rest);
        Ok(decode_response(&frame, command, expected)?.to_vec())
    }
    async fn command(&mut self, command: u16, data: &[u8], expected: usize) -> Result<Vec<u8>> {
        let frame = encode_request(command, data)?;
        for attempt in 0..5 {
            let result = match self.stream.write(&frame).await {
                Ok(()) => self.response(command, expected).await,
                Err(error) => Err(error),
            };
            match result {
                Err(Error::Timeout | Error::Protocol(_)) if attempt < 4 => {
                    self.clock.sleep(Duration::from_millis(100)).await;
                    self.stream.purge().await?;
                }
                other => return other,
            }
        }
        Err(invalid("command retry limit"))
    }
    /// Reads model, serial and the model-specific firmware field.
    /// # Errors
    /// Unknown model, CRC/framing or transport errors.
    pub async fn identify(&mut self) -> Result<Identity> {
        let hardware = self.command(0x1833, &[], 256).await?;
        let software = self.command(0x1834, &[], 256).await?;
        let r = Reader::new(&hardware);
        let model = r.u32_le(4)?;
        if !matches!(model, 1 | 2 | 16) {
            return Err(Error::Unsupported("Seac model code"));
        }
        let identity = Identity {
            model,
            serial: r.u32_le(16)?,
            firmware: Reader::new(&software).u32_le(if model == 16 { 20 } else { 28 })?,
        };
        self.identity = Some(identity.clone());
        Ok(identity)
    }
    async fn memory(&mut self, identity: &Identity, address: u32, length: u32) -> Result<Vec<u8>> {
        if length == 0 || length > 2048 {
            return Err(invalid("memory request length"));
        }
        let mut payload = Vec::from(address.to_be_bytes());
        payload.extend(length.to_be_bytes());
        let expected = if identity.model == 16 {
            usize::try_from(length).map_err(|_| invalid("memory length"))?
        } else {
            2048
        };
        let mut data = self
            .command(identity.base().saturating_add(2), &payload, expected)
            .await?;
        data.truncate(usize::try_from(length).map_err(|_| invalid("memory length"))?);
        Ok(data)
    }
    async fn ring_read(
        &mut self,
        identity: &Identity,
        address: u32,
        length: u32,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Vec<u8>>> {
        let ring = identity.ring()?;
        let (first, second) = ring.segments(address, length)?;
        let mut data = Vec::new();
        for segment in [Some(first), second].into_iter().flatten() {
            let mut cursor = segment.start;
            while cursor < segment.end {
                if cancelled() {
                    return Ok(None);
                }
                let count = segment.end.saturating_sub(cursor).min(2048);
                data.extend(self.memory(identity, cursor, count).await?);
                cursor = cursor
                    .checked_add(count)
                    .ok_or_else(|| invalid("memory cursor overflow"))?;
            }
        }
        Ok(Some(data))
    }
    /// Downloads new dives newest first, using four-byte little-endian dive-number fingerprints.
    /// Corrupt newest headers are dropped; older corrupt records are retained as raw bytes.
    /// # Errors
    /// Identify first, invalid fingerprints, ranges, addresses, occupancy or transport errors.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut cancelled: impl FnMut() -> bool,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let identity = self
            .identity
            .clone()
            .ok_or_else(|| invalid("identify before download"))?;
        let known = fingerprint
            .map(|fp| {
                if fp.len() != 4 {
                    return Err(invalid("fingerprint length"));
                }
                Reader::new(fp).u32_le(0)
            })
            .transpose()?;
        if cancelled() {
            return Ok(DownloadOutcome::Cancelled);
        }
        let bytes = self.command(identity.base(), &[], 8).await?;
        let r = Reader::new(&bytes);
        let mut first = r.u32_be(0)?;
        let last = r.u32_be(4)?;
        if first > last || known.is_some_and(|n| n >= last) {
            return Ok(DownloadOutcome::Complete);
        }
        if let Some(known) = known.filter(|&n| n >= first) {
            first = known
                .checked_add(1)
                .ok_or_else(|| invalid("fingerprint increment overflow"))?;
        }
        let ring = identity.ring()?;
        let count = last
            .checked_sub(first)
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| invalid("dive number span"))?;
        if count > ring.len() / 128 {
            return Err(invalid("dive count exceeds ring capacity"));
        }
        let Some(addresses) = self
            .addresses(&identity, ring, first, last, &mut cancelled)
            .await?
        else {
            return Ok(DownloadOutcome::Cancelled);
        };
        let mut previous = None;
        let mut remaining = ring.len();
        for (number, address) in addresses {
            let Some(header) = self
                .ring_read(&identity, address, 128, &mut cancelled)
                .await?
            else {
                return Ok(DownloadOutcome::Cancelled);
            };
            let valid = log::header_valid(&header, number).is_ok();
            if previous.is_none() {
                if !valid {
                    previous = Some(address);
                    continue;
                }
                let size = log::record_size(&header)?;
                if size > ring.len() {
                    return Err(invalid("newest dive exceeds ring"));
                }
                previous = Some(ring.increment(address, size)?);
            }
            let end = previous.ok_or_else(|| invalid("missing profile end"))?;
            let distance = ring.distance(address, end)?;
            let span = if distance == 0 { ring.len() } else { distance };
            if span > remaining {
                break;
            }
            remaining = remaining.saturating_sub(span);
            previous = Some(address);
            let size = if valid {
                let size = log::record_size(&header)?;
                if size > span {
                    return Err(invalid("dive sample count exceeds occupied span"));
                }
                size
            } else {
                span
            };
            let Some(data) = self
                .ring_read(&identity, address, size, &mut cancelled)
                .await?
            else {
                return Ok(DownloadOutcome::Cancelled);
            };
            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            if on_dive(RawDive::new(number.to_le_bytes().to_vec(), data)).is_break() {
                return Ok(DownloadOutcome::Stopped);
            }
        }
        Ok(DownloadOutcome::Complete)
    }
    async fn addresses(
        &mut self,
        identity: &Identity,
        ring: Ring,
        first: u32,
        last: u32,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Vec<(u32, u32)>>> {
        let mut addresses = Vec::new();
        for number in (first..=last).rev() {
            if cancelled() {
                return Ok(None);
            }
            let bytes = self
                .command(identity.base().saturating_add(1), &number.to_be_bytes(), 4)
                .await?;
            let address = Reader::new(&bytes).u32_be(0)?;
            if !ring.contains(address) {
                return Err(invalid("dive address outside ring"));
            }
            addresses.push((number, address));
        }
        Ok(Some(addresses))
    }
    /// Returns the underlying stream; there is no logout command.
    pub fn close(self) -> S {
        self.stream
    }
}
impl<S: SerialControl, C: Clock> Screen<S, C> {
    /// Applies 115200 8N1 serial settings, then starts a serial session.
    /// # Errors
    /// Serial configuration or purge errors.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        stream.configure(SerialSettings::new(115_200)?).await?;
        Self::connect(stream, clock, Carriage::Serial).await
    }
}
