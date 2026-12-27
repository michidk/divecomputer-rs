//! Cressi Leonardo ASCII commands, dump download and pure ring/log decoding.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/cressi-leonardo.html).
// Arithmetic is bounded by validated u16 lengths, model memory sizes and fixed layouts.
#![allow(clippy::arithmetic_side_effects)]
// Keep the Rust 1.85 MSRV; the suggested replacements require newer Rust.
#![allow(clippy::manual_is_multiple_of, clippy::chunks_exact_to_as_chunks)]

use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::civil::datetime;
use crate::download::Delivery;
use crate::error::invalid;
use crate::protocol::cressi_goa::SerialPort;
use crate::protocol::cressi_goa::shared;
use crate::transport::read_vec;
use crate::{
    Error, Result,
    checksum::CRC_16_IBM_3740,
    dive::{Dive, DiveMode, Event, EventKind, RawDive},
    transport::{ByteStream, Clock},
    units::{Depth, Temperature},
};
use alloc::{string::ToString, vec::Vec};
use core::ops::ControlFlow;
use core::time::Duration;
/// Full memory image size from the memory-layout specification.
pub const MEMORY_SIZE: usize = 32000;
// Command and strict response header from Commands / Dump all memory.
const DUMP_COMMAND: &[u8] = b"{123DBA}";
const DUMP_HEADER: &[u8] = b"{!D5B3}";
const PROFILE_START: usize = 0x1438;
const PROFILE_END: usize = 0x7d00;
const PROFILE_SIZE: usize = PROFILE_END - PROFILE_START;
fn hex(data: &[u8]) -> Result<u16> {
    let mut n = 0u16;
    for b in data {
        let d = match b {
            b'0'..=b'9' => b - b'0',
            b'A'..=b'F' => b - b'A' + 10,
            _ => return Err(invalid("ASCII hex digit")),
        };
        n = n
            .checked_mul(16)
            .and_then(|v| v.checked_add(u16::from(d)))
            .ok_or_else(|| invalid("hex overflow"))?;
    }
    Ok(n)
}
fn append_hex(out: &mut Vec<u8>, v: u16, n: usize) {
    for i in (0..n).rev() {
        let d = u8::try_from((v >> (i * 4)) & 15).unwrap_or_default();
        out.push(if d < 10 { b'0' + d } else { b'A' + d - 10 });
    }
}
/// Encodes a memory read of 1..32 bytes; rejects address overflow.
///
/// # Errors
///
/// Returns a protocol error for an empty, oversized or overflowing memory range.
pub fn read_command(address: u16, length: u16) -> Result<Vec<u8>> {
    if length == 0 || length > 32 || address.checked_add(length).is_none() {
        return Err(invalid("memory read range"));
    }
    let mut frame = alloc::vec![b'{'];
    append_hex(&mut frame, address, 4);
    append_hex(&mut frame, length, 4);
    let crc = CRC_16_IBM_3740.checksum(Reader::new(&frame).slice(1, 8)?);
    append_hex(&mut frame, crc, 4);
    frame.push(b'}');
    Ok(frame)
}
/// Decodes a complete read response, checking ASCII CRC before converting bytes.
///
/// # Errors
///
/// Returns a protocol error for malformed lengths, integrity fields, pointers or record context.
pub fn decode_read(frame: &[u8], length: usize) -> Result<Vec<u8>> {
    if length == 0
        || length > 32
        || frame.len() != length * 2 + 6
        || frame.first() != Some(&b'{')
        || frame.last() != Some(&b'}')
    {
        return Err(invalid("read frame length or braces"));
    }
    let body = Reader::new(frame).slice(1, length * 2)?;
    if CRC_16_IBM_3740.checksum(body) != hex(Reader::new(frame).slice(1 + length * 2, 4)?)? {
        return Err(invalid("read response CRC"));
    }
    body.chunks_exact(2)
        .map(|b| u8::try_from(hex(b)?).map_err(|_| invalid("hex byte")))
        .collect()
}
/// Configured serial session. The line adapter is supplied by the host.
pub struct Session<S, C> {
    stream: S,
    clock: C,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Uses a line already configured to 115200 baud, 8N1, RTS high, DTR low, after wake-up.
    pub const fn configured(stream: S, clock: C) -> Self {
        Self { stream, clock }
    }
    /// Reads at most 32 bytes with up to five timeout/protocol retries.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn read(&mut self, address: u16, length: u16) -> Result<Vec<u8>> {
        let cmd = read_command(address, length)?;
        for attempt in 0..5 {
            let result = async {
                self.stream.write(&cmd).await?;
                decode_read(
                    &read_vec(
                        &mut self.stream,
                        usize::from(length) * 2 + 6,
                        Duration::from_secs(1),
                    )
                    .await?,
                    usize::from(length),
                )
            }
            .await;
            match result {
                Ok(v) => return Ok(v),
                Err(e) if attempt == 4 => return Err(e),
                Err(Error::Timeout | Error::Protocol(_)) => {
                    self.clock.sleep(Duration::from_millis(100)).await;
                    self.stream.purge().await?;
                }
                Err(e) => return Err(e),
            }
        }
        Err(invalid("read retry exhausted"))
    }
    /// Downloads and checks the strict dump header and binary CRC, with three attempts.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn dump(&mut self) -> Result<Vec<u8>> {
        for attempt in 0..3 {
            let result = async {
                self.stream.write(DUMP_COMMAND).await?;
                if read_vec(&mut self.stream, 7, Duration::from_secs(15)).await? != DUMP_HEADER {
                    return Err(invalid("dump header"));
                }
                let data = read_vec(&mut self.stream, MEMORY_SIZE, Duration::from_secs(15)).await?;
                if CRC_16_IBM_3740.checksum(&data)
                    != hex(&read_vec(&mut self.stream, 4, Duration::from_secs(1)).await?)?
                {
                    return Err(invalid("dump CRC"));
                }
                Ok(data)
            }
            .await;
            match result {
                Ok(v) => return Ok(v),
                Err(e) if attempt == 2 => return Err(e),
                Err(Error::Timeout | Error::Protocol(_)) => {
                    self.clock.sleep(Duration::from_millis(100)).await;
                    self.stream.purge().await?;
                }
                Err(e) => return Err(e),
            }
        }
        Err(invalid("dump retry exhausted"))
    }
    /// Downloads the full memory and delivers its dives newest first. Use
    /// [`Self::dump`] with [`Identity::parse`] for the identity at address zero.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        for dive in extract(&self.dump().await?, fingerprint)? {
            if delivery.push(dive).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
    /// Returns the underlying adapter. No shutdown command is documented.
    pub fn into_inner(self) -> S {
        self.stream
    }
}
impl<S: SerialPort, C: Clock> Session<S, C> {
    /// Applies wake-up variant A. The host must implement the line-control adapter.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        shared::configure_port(&mut stream, 115_200, true, true).await?;
        clock.sleep(Duration::from_millis(200)).await;
        shared::configure_port(&mut stream, 115_200, false, true).await?;
        clock.sleep(Duration::from_millis(100)).await;
        stream.purge().await?;
        Ok(Self { stream, clock })
    }
}
/// Identity at dump address zero. The alternative 0x1000 mapping is not assumed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Model code, one of 1, 4, 5, 6.
    pub model: u8,
    /// Serial number decoded as u24le.
    pub serial: u32,
}
impl Identity {
    /// Decodes the first four bytes and rejects unknown models.
    ///
    /// # Errors
    ///
    /// Returns unsupported for unknown layouts, or a protocol error for invalid lengths, checksums, dates or sample fields.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let reader = Reader::new(data);
        let model = reader.u8(0)?;
        if !matches!(model, 1 | 4 | 5 | 6) {
            return Err(Error::Unsupported("Cressi Leonardo model"));
        }
        Ok(Self {
            model,
            serial: u32::from(reader.u8(1)?)
                | (u32::from(reader.u8(2)?) << 8)
                | (u32::from(reader.u8(3)?) << 16),
        })
    }
}
fn pointer(p: usize) -> Result<usize> {
    if !(PROFILE_START..PROFILE_END).contains(&p) || p % 2 != 0 {
        Err(invalid("profile pointer"))
    } else {
        Ok(p)
    }
}
/// Extracts newest-first records, validates cross pointers and stops at a five-byte fingerprint.
/// Overwritten old profiles produce header-only records, as specified.
///
/// # Errors
///
/// Returns a protocol error for malformed lengths, integrity fields, pointers or record context.
pub fn extract(memory: &[u8], fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    let memory_reader = Reader::new(memory);
    if memory.len() != MEMORY_SIZE || fingerprint.is_some_and(|f| f.len() != 5) {
        return Err(invalid("memory/fingerprint size"));
    }
    let ptr = usize::from(memory_reader.u16_le(0x64)?);
    if !(0x100..PROFILE_START).contains(&ptr) || (ptr - 0x100) % 82 != 0 {
        return Err(invalid("latest logbook pointer"));
    }
    let latest = (ptr - 0x100) / 82;
    let mut previous = pointer(usize::from(memory_reader.u16_le(0x66)?))?;
    let mut used = 0;
    let mut out = Vec::new();
    for i in 0..60 {
        let index = (latest + 60 - i) % 60;
        let entry = memory_reader.slice(0x100 + index * 82, 82)?;
        if entry.iter().all(|b| *b == 255) {
            break;
        }
        let fp = Reader::new(entry).slice(8, 5)?;
        if Some(fp) == fingerprint {
            break;
        }
        let start = pointer(usize::from(Reader::new(entry).u16_le(2)?))?;
        let end = pointer(usize::from(Reader::new(entry).u16_le(4)?))?;
        let after = PROFILE_START + (end - PROFILE_START + 2) % PROFILE_SIZE;
        if previous != after {
            return Err(invalid("profile continuity"));
        }
        previous = start;
        let distance = (end + PROFILE_SIZE - start) % PROFILE_SIZE;
        if distance < 2 {
            return Err(invalid("profile endpoints overlap"));
        }
        let len = distance - 2;
        used += len + 4;
        let mut raw = entry.to_vec();
        if used <= PROFILE_SIZE {
            if usize::from(memory_reader.u16_le(start)?) != end
                || usize::from(memory_reader.u16_le(end)?) != start
            {
                return Err(invalid("profile cross-check words"));
            }
            let at = PROFILE_START + (start - PROFILE_START + 2) % PROFILE_SIZE;
            raw.extend_from_slice(&shared::ring(memory, PROFILE_START, PROFILE_END, at, len)?);
        }
        out.push(RawDive::new(fp.to_vec(), raw));
    }
    Ok(out)
}
/// Parses one 82-byte entry plus samples. Drake sample depth is left absent because its
/// documented masks disagree; raw words are emitted as vendor events instead.
///
/// # Errors
///
/// Returns unsupported for unknown layouts, or a protocol error for invalid lengths, checksums, dates or sample fields.
pub fn parse(identity: &Identity, data: &[u8]) -> Result<Dive> {
    let reader = Reader::new(data);
    reader.slice(0, 82)?;
    if data.len() > 82 + PROFILE_SIZE {
        return Err(invalid("dive exceeds profile ring"));
    }
    if (data.len() - 82) % 2 != 0 {
        return Err(invalid("odd sample bytes"));
    }
    let mut dive = Dive::default();
    dive.device.brand = Some("Cressi".to_string());
    dive.device.model = Some(
        match identity.model {
            1 => "Leonardo",
            4 => "Giotto",
            5 => "Newton",
            6 => "Drake",
            _ => return Err(Error::Unsupported("Cressi Leonardo model")),
        }
        .to_string(),
    );
    dive.device.serial = Some(identity.serial.to_string());
    dive.start = Some(datetime(
        2000 + u16::from(reader.u8(8)?),
        reader.u8(9)?,
        reader.u8(10)?,
        reader.u8(11)?,
        reader.u8(12)?,
        0,
    )?);
    let drake = identity.model == 6;
    let interval = if drake {
        u64::from(reader.u8(0x17)?)
    } else {
        20
    };
    if interval == 0 {
        return Err(invalid("zero sample interval"));
    }
    dive.mode = Some(if drake {
        DiveMode::Freedive
    } else {
        DiveMode::OpenCircuit
    });
    dive.duration = Some(Duration::from_secs(u64::from(reader.u16_le(6)?) * interval));
    dive.max_depth = Some(Depth::from_metres(f64::from(reader.u16_le(0x20)?) / 10.0));
    dive.min_temperature = Some(Temperature::from_celsius(f64::from(reader.u8(0x22)?)));
    if !drake {
        let o = reader.u8(0x19)?;
        dive.gas_mixes
            .push(shared::gas(if o == 255 { 21 } else { o })?);
    }
    let mut at = 82;
    let mut time = 0u64;
    while at < data.len() {
        let value = reader.u16_le(at)?;
        if at + 4 <= data.len() && reader.u16_le(at + 2)? == 0xff00 {
            time += u64::from(reader.u8(at)?) + u64::from(reader.u8(at + 1)? & 7) * 60;
            shared::sample(&mut dive, Duration::from_secs(time), 0);
            at += 4;
        } else {
            time += interval;
            let t = Duration::from_secs(time);
            if drake {
                dive.events.push(Event::new(
                    t,
                    EventKind::Vendor {
                        code: 0x4352_4452,
                        value: u32::from(value),
                    },
                ));
            } else {
                shared::sample(&mut dive, t, value & 0x7ff);
                let warning = value >> 14;
                if warning != 0 {
                    dive.events.push(Event::new(
                        t,
                        EventKind::Vendor {
                            code: 0x4352_4153,
                            value: u32::from(warning),
                        },
                    ));
                }
            }
            at += 2;
        }
    }
    Ok(dive)
}
