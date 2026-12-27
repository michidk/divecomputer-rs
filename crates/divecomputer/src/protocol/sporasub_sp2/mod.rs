//! Sporasub SP2 serial sessions, memory extraction and pure freedive parsing.
//!
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/sporasub-sp2.html).
//! Header temperature semantics are unresolved; raw header values remain available.

use crate::DownloadOutcome;
use crate::civil::datetime;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Error, Result,
    bytes::Reader,
    checksum::Sum16,
    dive::{Dive, DiveMode, RawDive, Salinity, Sample},
    transport::{ByteStream, Clock, SerialControl, SerialSettings, read_exact},
    units::{Depth, Temperature},
};
use alloc::{vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(1);
const MEMORY_SIZE: usize = 0x1_0000;
const LOG_BEGIN: usize = 0x60;
const HEADER_SIZE: usize = 32;
const PAGE_SIZE: usize = 128;
const VERSION: u8 = 0x10;
const READ: u8 = 0x12;
const SET_CLOCK: u8 = 0x39;

/// SP2 frame codec. Length covers the command and payload; checksum is big-endian sum16.
pub mod packet {
    use super::{Reader, Result, Sum16, Vec, invalid};

    /// Encodes one request or response without silently shortening its payload.
    ///
    /// # Errors
    /// Rejects payloads whose command-plus-payload length exceeds `u16`.
    pub fn encode(command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        let length = payload
            .len()
            .checked_add(1)
            .and_then(|v| u16::try_from(v).ok())
            .ok_or_else(|| invalid("frame length"))?;
        let mut frame = Vec::from([0xa0, 0xa2]);
        frame.extend_from_slice(&length.to_be_bytes());
        frame.push(command);
        frame.extend_from_slice(payload);
        let checksum = Sum16::of(frame.get(4..).ok_or_else(|| invalid("frame body"))?).value();
        frame.extend_from_slice(&checksum.to_be_bytes());
        frame.extend_from_slice(&[0xb0, 0xb3]);
        Ok(frame)
    }

    /// Validates an entire frame and returns its payload without framing bytes.
    ///
    /// # Errors
    /// Rejects unexpected commands, lengths, markers, checksums and trailing bytes.
    pub fn decode(frame: &[u8], command: u8, payload_length: usize) -> Result<&[u8]> {
        let reader = Reader::new(frame);
        let body_end = payload_length
            .checked_add(5)
            .ok_or_else(|| invalid("frame length overflow"))?;
        if frame.len()
            != payload_length
                .checked_add(9)
                .ok_or_else(|| invalid("frame size"))?
            || reader.slice(0, 2)? != [0xa0, 0xa2]
            || usize::from(reader.u16_be(2)?) != payload_length.saturating_add(1)
            || reader.u8(4)? != command
            || reader.slice(body_end.saturating_add(2), 2)? != [0xb0, 0xb3]
            || Sum16::of(reader.slice(4, payload_length.saturating_add(1))?).value()
                != reader.u16_be(body_end)?
        {
            return Err(invalid("invalid response framing or checksum"));
        }
        reader.slice(5, payload_length)
    }
}

/// Complete version bytes and the documented serial number.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Version response, including unknown fields.
    pub raw: [u8; 23],
    /// Big-endian serial at version offsets 1 and 2.
    pub serial: u16,
}

/// Strict sequential session. Reconnect after an error or an interrupted operation.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    identity: Option<Identity>,
    failed: bool,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Wraps a connected stream already configured to 460800 baud, 8N1, no flow control.
    /// Set DTR high and RTS low, wait 100 ms, then purge before identification.
    #[must_use]
    pub const fn configured(stream: S, clock: C) -> Self {
        Self {
            stream,
            clock,
            identity: None,
            failed: false,
        }
    }

    /// Identity obtained during startup, absent until identification succeeds.
    #[must_use]
    pub const fn identity(&self) -> Option<&Identity> {
        self.identity.as_ref()
    }

    async fn exchange(
        &mut self,
        command: u8,
        payload: &[u8],
        expected: usize,
        retries: u8,
    ) -> Result<Vec<u8>> {
        if expected > PAGE_SIZE {
            return Err(invalid("response exceeds page size"));
        }
        let request = packet::encode(command, payload)?;
        let response_command = command
            .checked_add(1)
            .ok_or_else(|| invalid("response command overflow"))?;
        for attempt in 0..=retries {
            let result = async {
                self.stream.write(&request).await?;
                let mut response = vec![0; expected.saturating_add(9)];
                read_exact(&mut self.stream, &mut response, TIMEOUT).await?;
                Ok(packet::decode(&response, response_command, expected)?.to_vec())
            }
            .await;
            match result {
                Err(Error::Timeout | Error::Protocol(_)) if attempt < retries => {
                    self.clock.sleep(Duration::from_millis(100)).await;
                    self.stream.purge().await?;
                }
                other => return other,
            }
        }
        Err(invalid("retry limit"))
    }

    /// Reads version exactly once. The initial query is never retried.
    ///
    /// # Errors
    /// Rejects failed/reused sessions, framing/checksum errors and backend failures.
    pub async fn identify(&mut self) -> Result<Identity> {
        if self.failed || self.identity.is_some() {
            return Err(invalid("identify requires a fresh session"));
        }
        self.failed = true;
        self.stream.purge().await?;
        let response = self.exchange(VERSION, &[], 23, 0).await?;
        let identity = Identity {
            raw: Reader::new(&response).field(0)?,
            serial: Reader::new(&response).u16_be(1)?,
        };
        self.identity = Some(identity.clone());
        self.failed = false;
        Ok(identity)
    }

    /// Reads the bounded 64 KiB image, then emits newest dives first.
    /// Callback cancellation stops delivery; a stored fingerprint stops before delivery.
    ///
    /// # Errors
    /// Requires identification. Rejects malformed memory/log boundaries and transport failures.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if self.failed || self.identity.is_none() {
            return Err(invalid("identify first; reconnect after failure"));
        }
        if fingerprint.is_some_and(|f| f.len() != 6) {
            return Err(invalid("fingerprint must contain six bytes"));
        }
        self.failed = true;
        let mut memory = Vec::with_capacity(MEMORY_SIZE);
        for address in (0..MEMORY_SIZE).step_by(PAGE_SIZE) {
            let address = u16::try_from(address).map_err(|_| invalid("memory address"))?;
            let [lo, hi] = address.to_le_bytes();
            memory.extend(self.exchange(READ, &[lo, hi, 128], PAGE_SIZE, 4).await?);
        }
        for raw in extract(&memory, fingerprint)? {
            if delivery.push(raw).is_break() {
                break;
            }
        }
        self.failed = false;
        Ok(delivery.finish())
    }

    /// Sets a validated local clock. No time zone is transmitted.
    ///
    /// # Errors
    /// Rejects years outside 2000..=2255, fractional seconds, failed sessions or rejection.
    pub async fn set_clock(&mut self, time: jiff::civil::DateTime) -> Result<()> {
        if self.failed || self.identity.is_none() {
            return Err(invalid("identify first; reconnect after failure"));
        }
        let year = time
            .year()
            .checked_sub(2000)
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| invalid("clock year"))?;
        if time.subsec_nanosecond() != 0 {
            return Err(invalid("clock fractions unsupported"));
        }
        let mut payload = vec![year];
        for value in [
            time.month(),
            time.day(),
            time.hour(),
            time.minute(),
            time.second(),
        ] {
            payload.push(u8::try_from(value).map_err(|_| invalid("clock component"))?);
        }
        self.failed = true;
        if self.exchange(SET_CLOCK, &payload, 1, 4).await? != [0] {
            return Err(invalid("clock rejected"));
        }
        self.failed = false;
        Ok(())
    }

    /// Returns the backend; this protocol has no logout command.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.stream
    }
}
impl<S: SerialControl, C: Clock> Session<S, C> {
    /// Configures the cable, delays, purges and identifies.
    ///
    /// # Errors
    /// Propagates unsupported serial controls, transport errors and version validation errors.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        stream.configure(SerialSettings::new(460_800)?).await?;
        stream.set_rts(false).await?;
        stream.set_dtr(true).await?;
        clock.sleep(Duration::from_millis(100)).await;
        let mut session = Self::configured(stream, clock);
        session.identify().await?;
        Ok(session)
    }
}

/// Extracts a complete image into newest-first raw records.
///
/// # Errors
/// Requires exactly 64 KiB and consistent sample counts, record alignment and log end.
/// A zero end pointer is rejected: the specification has not established a wrap sentinel.
pub fn extract(memory: &[u8], fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    if memory.len() != MEMORY_SIZE || fingerprint.is_some_and(|f| f.len() != 6) {
        return Err(invalid("memory or fingerprint length"));
    }
    let reader = Reader::new(memory);
    let count = usize::from(reader.u16_le(2)?);
    let end = usize::from(reader.u16_le(4)?);
    if !(LOG_BEGIN..=MEMORY_SIZE).contains(&end) {
        return Err(invalid("log end pointer"));
    }
    let mut address = LOG_BEGIN;
    let mut record_end = LOG_BEGIN;
    let mut dives = Vec::new();
    for _ in 0..count {
        let header = Reader::new(reader.slice(address, HEADER_SIZE)?);
        let size = usize::from(header.u16_le(0)?)
            .checked_mul(4)
            .and_then(|v| v.checked_add(HEADER_SIZE))
            .ok_or_else(|| invalid("record size"))?;
        record_end = address
            .checked_add(size)
            .ok_or_else(|| invalid("record end"))?;
        if record_end > end {
            return Err(invalid("record exceeds log end"));
        }
        dives.push(RawDive::new(
            header.slice(2, 6)?.to_vec(),
            reader.slice(address, size)?.to_vec(),
        ));
        address = record_end
            .checked_add(31)
            .map(|v| v & !31)
            .ok_or_else(|| invalid("aligned record end"))?;
    }
    if end != address && end != record_end {
        return Err(invalid("dive count and log end disagree"));
    }
    dives.reverse();
    if let Some(known) = fingerprint {
        if let Some(index) = dives.iter().position(|d| d.fingerprint() == known) {
            dives.truncate(index);
        }
    }
    Ok(dives)
}

/// A timestamped heart-rate reading in beats per minute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HeartRate {
    /// Elapsed time.
    pub time: Duration,
    /// Nonzero recorded heart rate.
    pub beats_per_minute: u8,
}

/// Converted common fields plus values the common model cannot represent.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ParsedDive {
    /// Common dive data. Header temperatures are absent because their semantics conflict.
    pub dive: Dive,
    /// Original 32-byte header, retaining unknown and disputed values.
    pub raw_header: [u8; HEADER_SIZE],
    /// Nonzero heart-rate readings, also available in the common samples.
    pub heart_rates: Vec<HeartRate>,
}

/// Parses an exact header-plus-profile record without I/O.
///
/// # Errors
/// Rejects length/count disagreement, invalid dates and invalid duration seconds.
pub fn parse(data: &[u8]) -> Result<ParsedDive> {
    let reader = Reader::new(data);
    let count = usize::from(reader.u16_le(0)?);
    let length = count
        .checked_mul(4)
        .and_then(|v| v.checked_add(HEADER_SIZE))
        .ok_or_else(|| invalid("sample size"))?;
    if data.len() != length {
        return Err(invalid("sample count and length disagree"));
    }
    let date_component =
        |offset| i8::try_from(reader.u8(offset)?).map_err(|_| invalid("date component"));
    let start = datetime(
        2000i16.saturating_add(i16::from(reader.u8(4)?)),
        date_component(3)?,
        date_component(2)?,
        date_component(7)?,
        date_component(6)?,
        date_component(5)?,
    )?;
    let seconds = reader.u8(8)?;
    if seconds >= 60 {
        return Err(invalid("duration seconds"));
    }
    let settings = reader.u8(0x1a)?;
    let interval: u64 = match settings & 3 {
        0 => 1,
        1 => 2,
        2 => 5,
        _ => 10,
    };
    let mut dive = Dive::default();
    dive.start = Some(start);
    dive.duration = Some(Duration::from_secs(
        u64::from(reader.u8(9)?)
            .saturating_mul(60)
            .saturating_add(u64::from(seconds)),
    ));
    dive.max_depth = Some(Depth::from_metres(f64::from(reader.u16_le(0x14)?) / 100.0));
    dive.mode = Some(DiveMode::Freedive);
    dive.salinity = Some(if settings & 8 != 0 {
        Salinity::Fresh
    } else {
        Salinity::Salt
    });
    dive.device.brand = Some("Sporasub".into());
    dive.device.model = Some("SP2".into());
    let mut heart_rates = Vec::new();
    let mut elapsed = 0u64;
    for bytes in reader
        .slice(HEADER_SIZE, data.len().saturating_sub(HEADER_SIZE))?
        .chunks_exact(4)
    {
        elapsed = elapsed
            .checked_add(interval)
            .ok_or_else(|| invalid("elapsed time overflow"))?;
        let packed = Reader::new(bytes).u32_le(0)?;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(elapsed);
        sample.depth = Some(Depth::from_metres(f64::from(packed & 0x3fff) / 100.0));
        sample.temperature = Some(Temperature::from_celsius(
            f64::from((packed >> 14) & 0x3ff) / 10.0 - 20.0,
        ));
        let heart_rate = u8::try_from(packed >> 24).map_err(|_| invalid("heart rate"))?;
        sample.heart_rate = crate::units::HeartRate::from_beats_per_minute(u16::from(heart_rate));
        if heart_rate != 0 {
            heart_rates.push(HeartRate {
                time: sample.time,
                beats_per_minute: heart_rate,
            });
        }
        dive.samples.push(sample);
    }
    Ok(ParsedDive {
        dive,
        raw_header: reader.field(0)?,
        heart_rates,
    })
}
