//! Cressi Goa serial/BLE commands and versioned logs.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/cressi-goa.html).
// Arithmetic is bounded by validated u16 lengths, model memory sizes and fixed layouts.
#![allow(clippy::arithmetic_side_effects)]
// Keep the Rust 1.85 MSRV; the suggested replacements require newer Rust.
#![allow(clippy::manual_is_multiple_of, clippy::chunks_exact_to_as_chunks)]

use crate::bytes::Reader;
use crate::civil::datetime;
use crate::error::invalid;
use crate::transport::read_vec;
use crate::{
    Error, Result,
    checksum::CRC_16_XMODEM,
    dive::RawDive,
    transport::{ByteStream, Clock, PacketLink},
};
use alloc::vec::Vec;
use core::{ops::ControlFlow, time::Duration};
mod parser;
pub(crate) mod shared;
pub use crate::transport::SerialControl as SerialPort;
pub use parser::parse;
// Serial command bytes from Commands / Serial frame.
const CMD_IDENTITY: u8 = 0x00;
const CMD_SET_CLOCK: u8 = 0x13;
const CMD_EXIT: u8 = 0x1d;
const CMD_INDEX_OLD: u8 = 0x21;
const CMD_DIVE: u8 = 0x22;
const CMD_INDEX_NEW: u8 = 0x23;
// Bulk flow control from Framing and integrity / Bulk data, serial.
const ACK: u8 = 0x06;
const NAK: u8 = 0x15;
const EOT: u8 = 0x04;

/// Identity with raw unknown fields retained.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Raw 9- or 11-byte identity block, including unknown bytes.
    pub raw: Vec<u8>,
    /// Serial number.
    pub serial: u32,
    /// Model code.
    pub model: u8,
    /// Decimal firmware version.
    pub firmware: u16,
    /// Record format version 0..5.
    pub format: u16,
}
impl Identity {
    /// Parses a serial identity or the concatenated BLE characteristics.
    /// Rejects unknown models, firmware mappings and format versions.
    ///
    /// # Errors
    ///
    /// Returns unsupported for unknown models or versions, or a protocol error for malformed identity bytes.
    pub fn parse(raw: &[u8]) -> Result<Self> {
        let raw_reader = Reader::new(raw);
        if !matches!(raw.len(), 9 | 11) {
            return Err(invalid("Goa identity length"));
        }
        let model = raw_reader.u8(4)?;
        if !matches!(model, 1..=6 | 9 | 10) {
            return Err(Error::Unsupported("Cressi Goa model"));
        }
        let firmware = raw_reader.u16_le(5)?;
        let format = if raw.len() == 11 {
            raw_reader.u16_le(9)?
        } else {
            match firmware {
                100..=110 => 3,
                161..=165 => 0,
                166..=169 => 1,
                170..=179 => 2,
                200..=299 => 4,
                300.. => 5,
                _ => return Err(Error::Unsupported("Cressi Goa firmware mapping")),
            }
        };
        if format > 5 {
            return Err(Error::Unsupported("Cressi Goa data format"));
        }
        Ok(Self {
            raw: raw.to_vec(),
            serial: u32::from_le_bytes([
                raw_reader.u8(0)?,
                raw_reader.u8(1)?,
                raw_reader.u8(2)?,
                raw_reader.u8(3)?,
            ]),
            model,
            firmware,
            format,
        })
    }
    /// Reported product name, or an error for a manually constructed unknown identity.
    ///
    /// # Errors
    ///
    /// Returns unsupported for an unknown model code.
    pub fn model_name(&self) -> Result<&'static str> {
        match self.model {
            1 => Ok("Cartesio"),
            2 => Ok("Goa"),
            3 => Ok("Leonardo 2.0"),
            4 => Ok("Donatello"),
            5 => Ok("Michelangelo"),
            6 => Ok("Raffaello"),
            9 => Ok("Neon"),
            10 => Ok("Nepto"),
            _ => Err(Error::Unsupported("Cressi Goa model")),
        }
    }
}
/// Encodes a serial command with at most 12 argument bytes and an XMODEM CRC.
///
/// # Errors
///
/// Returns a protocol error when more than 12 argument bytes are supplied.
pub fn encode(command: u8, args: &[u8]) -> Result<Vec<u8>> {
    if args.len() > 12 {
        return Err(invalid("Goa command arguments"));
    }
    let mut frame = alloc::vec![
        0xaa,
        0xaa,
        0xaa,
        u8::try_from(args.len()).map_err(|_| invalid("argument length"))?,
        command
    ];
    frame.extend_from_slice(args);
    let crc = CRC_16_XMODEM.checksum(Reader::new(&frame).slice(3, args.len() + 2)?);
    frame.extend_from_slice(&crc.to_le_bytes());
    frame.push(0x55);
    Ok(frame)
}
/// Decodes a complete serial frame. The reply command byte is returned without assuming
/// it echoes the request, because references disagree about its meaning.
///
/// # Errors
///
/// Returns a protocol error for malformed lengths, integrity fields, pointers or record context.
pub fn decode(frame: &[u8]) -> Result<(u8, Vec<u8>)> {
    let frame_reader = Reader::new(frame);
    if frame_reader.slice(0, 3)? != [0xaa; 3] {
        return Err(invalid("Goa frame prefix"));
    }
    let len = usize::from(frame_reader.u8(3)?);
    if len > 12 || frame.len() != len + 8 || frame.last() != Some(&0x55) {
        return Err(invalid("Goa frame length/trailer"));
    }
    if CRC_16_XMODEM.checksum(frame_reader.slice(3, len + 2)?) != frame_reader.u16_le(len + 5)? {
        return Err(invalid("Goa frame CRC"));
    }
    Ok((frame_reader.u8(4)?, frame_reader.slice(5, len)?.to_vec()))
}
/// Raw index entry retained with its dive number, mode and fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    /// Complete 15- or 23-byte entry.
    pub raw: Vec<u8>,
    /// Device dive number.
    pub number: u16,
    /// Raw mode code.
    pub mode: u8,
    /// Six local date/time bytes.
    pub fingerprint: Vec<u8>,
}
/// Parses index entries in wire order; iteration for downloads is reversed.
///
/// # Errors
///
/// Returns a protocol error for malformed lengths, integrity fields, pointers or record context.
pub fn index(identity: &Identity, data: &[u8]) -> Result<Vec<Entry>> {
    if identity.format > 5 {
        return Err(Error::Unsupported("Cressi Goa format"));
    }
    let (size, fp) = if identity.format < 4 {
        (23, 17)
    } else {
        (15, 3)
    };
    if data.len() % size != 0 {
        return Err(invalid("Goa index entry alignment"));
    }
    data.chunks_exact(size)
        .map(|raw| {
            Ok(Entry {
                raw: raw.to_vec(),
                number: Reader::new(raw).u16_le(0)?,
                mode: Reader::new(raw).u8(2)?,
                fingerprint: Reader::new(raw).slice(fp, 6)?.to_vec(),
            })
        })
        .collect()
}
/// A downloaded record includes all context needed by the pure parser.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Record {
    /// Device identity, including unknown bytes.
    pub identity: Identity,
    /// Index entry containing the mode and fingerprint.
    pub entry: Entry,
    /// Dive record after stripping the bulk payload length.
    pub dive: RawDive,
}
impl Record {
    /// Restores a downloaded record from its saved identity, index entry and payload.
    /// Fails when the record number or six-byte fingerprint disagrees with the index.
    ///
    /// # Errors
    ///
    /// Returns a protocol error for malformed lengths, integrity fields, pointers or record context.
    pub fn new(identity: &Identity, entry: Entry, data: Vec<u8>) -> Result<Self> {
        record(identity, entry, data)
    }
}
fn record(identity: &Identity, entry: Entry, data: Vec<u8>) -> Result<Record> {
    let fp = if identity.format < 4 { 12 } else { 4 };
    if Reader::new(&data).u16_le(0)? != entry.number
        || Reader::new(&data).slice(fp, 6)? != entry.fingerprint
    {
        return Err(invalid("Goa record/index identity mismatch"));
    }
    let dive = RawDive::new(entry.fingerprint.clone(), data);
    Ok(Record {
        identity: identity.clone(),
        entry,
        dive,
    })
}
fn trim_bulk(blocks: &[u8]) -> Result<Vec<u8>> {
    let len = usize::from(Reader::new(blocks).u16_le(0)?);
    let expected = (len + 2).div_ceil(512) * 512;
    if blocks.len() != expected {
        return Err(invalid("Goa bulk padded length"));
    }
    Ok(Reader::new(blocks).slice(2, len)?.to_vec())
}
/// Serial session on a configured host adapter.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    identity: Identity,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Identifies an already configured 115200 baud, 8N1 serial line, after wake-up/purge.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn configured(stream: S, clock: C) -> Result<Self> {
        let mut stream = stream;
        let data = serial_exchange(&mut stream, &clock, CMD_IDENTITY, &[]).await?;
        Ok(Self {
            stream,
            clock,
            identity: Identity::parse(&data)?,
        })
    }
    /// The identity used to select index and log layouts.
    pub const fn identity(&self) -> &Identity {
        &self.identity
    }
    async fn exchange(&mut self, cmd: u8, args: &[u8]) -> Result<Vec<u8>> {
        serial_exchange(&mut self.stream, &self.clock, cmd, args).await
    }
    async fn bulk(&mut self) -> Result<Vec<u8>> {
        let mut blocks = Vec::new();
        let mut failures = 0;
        loop {
            let first = read_vec(&mut self.stream, 1, Duration::from_secs(3)).await?;
            if first == [EOT] {
                self.clock.sleep(Duration::from_millis(50)).await;
                self.stream.write(&[ACK]).await?;
                return trim_bulk(&blocks);
            }
            let mut packet = first;
            packet
                .extend_from_slice(&read_vec(&mut self.stream, 516, Duration::from_secs(3)).await?);
            let payload = Reader::new(&packet).slice(3, 512)?;
            self.clock.sleep(Duration::from_millis(50)).await;
            if CRC_16_XMODEM.checksum(payload) != Reader::new(&packet).u16_le(515)? {
                failures += 1;
                self.stream.write(&[NAK]).await?;
                if failures >= 5 {
                    return Err(invalid("Goa bulk CRC retry limit"));
                }
                continue;
            }
            failures = 0;
            if blocks.len() + 512 > 66048 {
                return Err(invalid("Goa bulk exceeds u16 payload bound"));
            }
            blocks.extend_from_slice(payload);
            self.stream.write(&[ACK]).await?;
        }
    }
    async fn request_bulk(&mut self, cmd: u8, args: &[u8]) -> Result<Vec<u8>> {
        if !self.exchange(cmd, args).await?.is_empty() {
            return Err(invalid("Goa expected empty acceptance"));
        }
        self.bulk().await
    }
    /// Requests the version-specific index and downloads newer dives, newest first.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn download(&mut self, fingerprint: Option<&[u8]>) -> Result<Vec<Record>> {
        let mut records = Vec::new();
        self.download_with_callback(fingerprint, |record| {
            records.push(record);
            ControlFlow::Continue(())
        })
        .await?;
        Ok(records)
    }
    /// Delivers each record before requesting another, newest first.
    /// A callback break stops before any further dive request. Previously delivered
    /// records remain available to the caller if a later request fails.
    ///
    /// # Errors
    /// Invalid fingerprints, malformed responses, checksum or transport failures.
    pub async fn download_with_callback(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut callback: impl FnMut(Record) -> ControlFlow<()>,
    ) -> Result<()> {
        if fingerprint.is_some_and(|f| f.len() != 6) {
            return Err(invalid("Goa fingerprint length"));
        }
        let cmd = if self.identity.format < 4 {
            CMD_INDEX_OLD
        } else {
            CMD_INDEX_NEW
        };
        let payload = self.request_bulk(cmd, &[]).await?;
        let entries = index(&self.identity, &payload)?;
        for entry in entries.into_iter().rev() {
            if entry.number == 0 || fingerprint == Some(entry.fingerprint.as_slice()) {
                break;
            }
            let data = self
                .request_bulk(CMD_DIVE, &entry.number.to_le_bytes())
                .await?;
            if callback(record(&self.identity, entry, data)?).is_break() {
                break;
            }
        }
        Ok(())
    }
    /// Sets the device's local civil clock, checking the date and time first.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn set_clock(
        &mut self,
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<()> {
        datetime(year, month, day, hour, minute, 0)?;
        if second > 59 {
            return Err(invalid("clock second"));
        }
        let mut args = year.to_le_bytes().to_vec();
        args.extend_from_slice(&[month, day, hour, minute, second]);
        if !self.exchange(CMD_SET_CLOCK, &args).await?.is_empty() {
            return Err(invalid("clock acceptance"));
        }
        Ok(())
    }
    /// Leaves PC-link mode and returns the transport.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn close(mut self) -> Result<S> {
        if !self.exchange(CMD_EXIT, &[]).await?.is_empty() {
            return Err(invalid("exit acceptance"));
        }
        Ok(self.stream)
    }
}
impl<S: SerialPort, C: Clock> Session<S, C> {
    /// Applies serial wake-up variant A, then identifies the device.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        shared::configure_port(&mut stream, 115_200, false, false).await?;
        clock.sleep(Duration::from_millis(100)).await;
        stream.purge().await?;
        Self::configured(stream, clock).await
    }
}
const BLE_END: &[u8] = b"EOT xmodem\0\0\0\0\0\0";
/// BLE session using discovered/validated characteristic roles and a caller-read identity.
/// The protocol does not claim the disputed GATT roles are established.
pub struct BleSession<L, C> {
    link: L,
    clock: C,
    identity: Identity,
}
impl<L: PacketLink, C: Clock> BleSession<L, C> {
    /// Uses the 9/11-byte identity assembled by the caller from identity characteristics.
    pub fn new(link: L, clock: C, identity: Identity) -> Self {
        Self {
            link,
            clock,
            identity,
        }
    }
    async fn request(&mut self, cmd: &[u8]) -> Result<Vec<u8>> {
        if self.link.max_packet_len() == 0 {
            return Err(invalid("BLE zero write capacity"));
        }
        self.clock.sleep(Duration::from_secs(2)).await;
        for chunk in cmd.chunks(20.min(self.link.max_packet_len())) {
            self.link.send(chunk).await?;
        }
        let mut blocks = Vec::new();
        // Length determines block boundaries. The text trailer is checked only after
        // the announced padded data, so payload bytes resembling it stay payload.
        let mut required = None;
        loop {
            let packet = self.link.receive(Duration::from_secs(10)).await?;
            if packet.is_empty() {
                return Err(invalid("empty BLE notification"));
            }
            if blocks.len() + packet.len() > 66064 {
                return Err(invalid("BLE bulk length limit"));
            }
            blocks.extend_from_slice(&packet);
            if required.is_none() && blocks.len() >= 2 {
                required =
                    Some((usize::from(Reader::new(&blocks).u16_le(0)?) + 2).div_ceil(512) * 512);
            }
            if let Some(n) = required.filter(|n| blocks.len() >= n + 16) {
                if blocks.len() != n + 16 || Reader::new(&blocks).slice(n, 16)? != BLE_END {
                    return Err(invalid("BLE bulk trailer"));
                }
                blocks.truncate(n);
                return trim_bulk(&blocks);
            }
        }
    }
    /// Fetches the index and downloads newer dives; BLE dive numbers use big endian.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn download(&mut self, fingerprint: Option<&[u8]>) -> Result<Vec<Record>> {
        let mut records = Vec::new();
        self.download_with_callback(fingerprint, |record| {
            records.push(record);
            ControlFlow::Continue(())
        })
        .await?;
        Ok(records)
    }
    /// Delivers each record before requesting another, newest first.
    /// A callback break stops before any further dive request. Previously delivered
    /// records remain available to the caller if a later request fails.
    ///
    /// # Errors
    /// Invalid fingerprints, malformed responses, checksum or transport failures.
    pub async fn download_with_callback(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut callback: impl FnMut(Record) -> ControlFlow<()>,
    ) -> Result<()> {
        if fingerprint.is_some_and(|f| f.len() != 6) {
            return Err(invalid("Goa fingerprint length"));
        }
        let payload = self.request(&[2, 0]).await?;
        let entries = index(&self.identity, &payload)?;
        for entry in entries.into_iter().rev() {
            if entry.number == 0 || fingerprint == Some(entry.fingerprint.as_slice()) {
                break;
            }
            let [hi, lo] = entry.number.to_be_bytes();
            let data = self.request(&[3, hi, lo]).await?;
            if callback(record(&self.identity, entry, data)?).is_break() {
                break;
            }
        }
        Ok(())
    }
    /// Returns the BLE link; no BLE shutdown command exists.
    pub fn into_inner(self) -> L {
        self.link
    }
}

async fn serial_exchange(
    stream: &mut impl ByteStream,
    clock: &impl Clock,
    cmd: u8,
    args: &[u8],
) -> Result<Vec<u8>> {
    clock.sleep(Duration::from_millis(100)).await;
    stream.write(&encode(cmd, args)?).await?;
    let mut frame = read_vec(stream, 4, Duration::from_secs(3)).await?;
    let len = usize::from(Reader::new(&frame).u8(3)?);
    if len > 12 {
        return Err(invalid("Goa reply argument limit"));
    }
    frame.extend_from_slice(&read_vec(stream, len + 4, Duration::from_secs(3)).await?);
    Ok(decode(&frame)?.1)
}
