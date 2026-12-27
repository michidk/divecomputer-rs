//! Suunto EON Steel, Steel Black, Core and D5 remote filesystem and SBEM parser.
//!
//! Implements the [family specification](https://michidk.github.io/divecomputer-rs/spec/families/suunto-eonsteel.html).
//! Raw records contain the four-byte local timestamp followed by the complete SBEM file.
//! Transport ownership stays with the caller: closing returns the link, which the caller
//! disconnects. The protocol has no logout command.

use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Error, Result,
    dive::RawDive,
    transport::{Clock, PacketLink},
};
use alloc::{format, string::String, vec::Vec};
use core::{ops::ControlFlow, time::Duration};

mod packet;
mod parser;
use packet::length;
pub use parser::parse;

/// Primary BLE service from the specification's BLE transport table.
pub const SERVICE_UUID: &str = "98ae7120-e62e-11e3-badd-0002a5d5c51b";
/// Host-to-device BLE write characteristic.
pub const WRITE_UUID: &str = "c6339440-e62e-11e3-a5b3-0002a5d5c51b";
/// Device-to-host BLE notification characteristic.
pub const NOTIFY_UUID: &str = "d0fd6b80-e62e-11e3-a2e9-0002a5d5c51b";

/// Command words from the specification's Commands table.
const INIT: u16 = 0x0000;
const FILE_OPEN: u16 = 0x0010;
const FILE_READ: u16 = 0x0110;
const FILE_CLOSE: u16 = 0x0510;
const FILE_STAT: u16 = 0x0710;
const DIRECTORY_OPEN: u16 = 0x0810;
const DIRECTORY_READ: u16 = 0x0910;
const DIRECTORY_CLOSE: u16 = 0x0a10;
/// The read token is echoed by the device; it is not an offset (Commands).
const READ_TOKEN: u32 = 1234;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FILES: usize = 65536;
const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

/// Message carriage selected by the discovered device transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Carriage {
    /// 64-byte HID reports including report ID 3F.
    Hid,
    /// HDLC and CRC-32 over BLE characteristic packets, writes at most 20 bytes.
    Ble,
}

/// Device information returned by the init exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Decimal device serial, retaining leading zeros.
    pub serial: String,
    /// Firmware word as big endian at init payload offset 0x20.
    pub firmware: u32,
    /// Uninterpreted init bytes. Model-byte interpretation remains unconfirmed.
    pub version: Vec<u8>,
    session_magic: u32,
}

/// Sequential request/reply session. Reconnect after a failed exchange.
pub struct Session<L, C> {
    link: L,
    clock: C,
    carriage: Carriage,
    magic: u32,
    sequence: u16,
    ready: bool,
    failed: bool,
}

impl<L: PacketLink, C: Clock> Session<L, C> {
    /// Creates an uninitialized session without performing I/O.
    #[must_use]
    pub const fn new(link: L, clock: C, carriage: Carriage) -> Self {
        Self {
            link,
            clock,
            carriage,
            magic: 1,
            sequence: 0,
            ready: false,
            failed: false,
        }
    }

    /// Performs the init handshake and validates the serial and firmware fields.
    ///
    /// # Errors
    /// Returns transport errors or malformed session/header/identity errors. A session
    /// cannot be initialized twice; reconnect after a failed initialization.
    pub async fn identify(&mut self) -> Result<Identity> {
        if self.ready {
            return Err(invalid("session already initialized"));
        }
        if self.carriage == Carriage::Ble {
            self.clock.sleep(Duration::from_millis(300)).await;
        }
        let version = self.exchange(INIT, &[2, 0, 42, 0]).await?;
        let identity = (|| {
            if version.len() < 48 {
                return Err(invalid("init payload shorter than 48 bytes"));
            }
            let serial_bytes = version
                .get(0x10..0x20)
                .ok_or_else(|| invalid("init serial missing"))?;
            let end = serial_bytes
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(serial_bytes.len());
            let digits = serial_bytes
                .get(..end)
                .ok_or_else(|| invalid("serial length"))?;
            if digits.is_empty()
                || !digits.iter().all(u8::is_ascii_digit)
                || serial_bytes
                    .get(end..)
                    .is_some_and(|tail| tail.iter().any(|&b| b != 0))
            {
                return Err(invalid("init serial is not NUL-padded decimal ASCII"));
            }
            let serial = core::str::from_utf8(digits)
                .map_err(|_| invalid("serial encoding"))?
                .into();
            let firmware = version
                .get(0x20..)
                .and_then(<[u8]>::first_chunk::<4>)
                .map(|v| u32::from_be_bytes(*v))
                .ok_or_else(|| invalid("init firmware missing"))?;
            Ok(Identity {
                serial,
                firmware,
                version,
                session_magic: self.magic,
            })
        })();
        match identity {
            Ok(identity) => {
                self.ready = true;
                if self.carriage == Carriage::Ble {
                    self.clock.sleep(Duration::from_millis(500)).await;
                }
                Ok(identity)
            }
            Err(error) => {
                self.failed = true;
                Err(error)
            }
        }
    }

    /// Enumerates dives newest first and downloads complete files until `fingerprint`
    /// matches or the callback breaks. The fingerprint must contain four bytes.
    ///
    /// # Errors
    /// Rejects malformed directory entries, reply headers, file sizes, echoed tokens,
    /// oversized or premature reads and invalid session state. Files are capped at
    /// 64 MiB and directories at 65536 entries to bound untrusted device data.
    pub async fn download(
        &mut self,
        identity: &Identity,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if !self.ready || identity.session_magic != self.magic {
            return Err(invalid("identify this session before download"));
        }
        if fingerprint.is_some_and(|fp| fp.len() != 4) {
            return Err(invalid("fingerprint must contain four bytes"));
        }
        self.exchange(DIRECTORY_OPEN, &path_payload("0:/dives"))
            .await?;
        let listing = self.enumerate().await;
        let closed = self.exchange(DIRECTORY_CLOSE, &[]).await;
        let mut files = listing?;
        closed?;
        files.sort_unstable_by_key(|entry| core::cmp::Reverse(entry.0));
        if files
            .windows(2)
            .any(|pair| matches!(pair, [a,b] if a.0 == b.0))
        {
            return Err(invalid("duplicate dive timestamp in directory"));
        }
        for (timestamp, name) in files {
            let fp = timestamp.to_le_bytes();
            if fingerprint == Some(fp.as_slice()) {
                break;
            }
            self.exchange(FILE_OPEN, &path_payload(&format!("0:/dives/{name}")))
                .await?;
            let contents = self.read_file().await;
            let closed = self.exchange(FILE_CLOSE, &[]).await;
            let contents = contents?;
            closed?;
            let mut data = fp.to_vec();
            data.extend_from_slice(&contents);
            if delivery.push(RawDive::new(fp.to_vec(), data)).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }

    /// Returns the transport for the caller to disconnect. There is no wire logout.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.link
    }

    async fn enumerate(&mut self) -> Result<Vec<(u32, String)>> {
        let mut files = Vec::new();
        let mut total = 0usize;
        loop {
            let reply = self.exchange(DIRECTORY_READ, &[]).await?;
            let count = length(Reader::new(&reply).u32_le(0)?)?;
            let last = Reader::new(&reply).u32_le(4)? != 0;
            total = total
                .checked_add(count)
                .ok_or_else(|| invalid("directory count overflow"))?;
            if total > MAX_FILES || (!last && count == 0) {
                return Err(invalid("directory exceeds limit or fails to advance"));
            }
            let mut bytes = reply.get(8..).ok_or_else(|| invalid("directory prefix"))?;
            for _ in 0..count {
                let kind = Reader::new(bytes).u32_le(0)?;
                let size = length(Reader::new(bytes).u32_le(4)?)?;
                bytes = bytes
                    .get(8..)
                    .ok_or_else(|| invalid("directory entry header"))?;
                let name_bytes = bytes
                    .get(..size)
                    .ok_or_else(|| invalid("truncated directory name"))?;
                bytes = bytes
                    .get(size..)
                    .ok_or_else(|| invalid("directory name length"))?;
                let (&terminator, tail) = bytes
                    .split_first()
                    .ok_or_else(|| invalid("missing directory terminator"))?;
                if terminator != 0 || !name_bytes.is_ascii() || name_bytes.contains(&0) {
                    return Err(invalid("directory name encoding/terminator"));
                }
                bytes = tail;
                if kind == 1 {
                    let name = core::str::from_utf8(name_bytes)
                        .map_err(|_| invalid("directory name ASCII"))?;
                    // Non-log files are unrelated filesystem entries. A .LOG entry must
                    // have exactly eight hexadecimal digits, preventing path traversal.
                    if let Some(stem) = name.strip_suffix(".LOG") {
                        if stem.len() != 8 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Err(invalid("invalid dive filename timestamp"));
                        }
                        let timestamp = u32::from_str_radix(stem, 16)
                            .map_err(|_| invalid("invalid dive filename timestamp"))?;
                        files.push((timestamp, name.into()));
                    }
                } else if kind != 2 {
                    return Err(invalid("unknown directory entry type"));
                }
            }
            if !bytes.is_empty() {
                return Err(invalid("trailing directory entry bytes"));
            }
            if last {
                return Ok(files);
            }
        }
    }

    async fn read_file(&mut self) -> Result<Vec<u8>> {
        let stat = self.exchange(FILE_STAT, &[]).await?;
        let size = length(Reader::new(&stat).u32_le(4)?)?;
        if size > MAX_FILE_BYTES {
            return Err(invalid("file exceeds 64 MiB limit"));
        }
        let mut data = Vec::new();
        while data.len() < size {
            let remaining = size
                .checked_sub(data.len())
                .ok_or_else(|| invalid("file size underflow"))?;
            let count = u32::try_from(remaining.min(1024)).map_err(|_| invalid("read size"))?;
            let mut request = READ_TOKEN.to_le_bytes().to_vec();
            request.extend_from_slice(&count.to_le_bytes());
            let reply = self.exchange(FILE_READ, &request).await?;
            if Reader::new(&reply).u32_le(0)? != READ_TOKEN {
                return Err(invalid("file read token mismatch"));
            }
            let actual = Reader::new(&reply).u32_le(4)?;
            let bytes = reply.get(8..).ok_or_else(|| invalid("file read prefix"))?;
            if actual == 0 || actual > count || length(actual)? != bytes.len() {
                return Err(invalid("file read count mismatch or premature EOF"));
            }
            data.extend_from_slice(bytes);
        }
        Ok(data)
    }

    async fn exchange(&mut self, command: u16, payload: &[u8]) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("session failed; reconnect required"));
        }
        let result = self.exchange_inner(command, payload).await;
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    async fn exchange_inner(&mut self, command: u16, payload: &[u8]) -> Result<Vec<u8>> {
        let request = packet::message(command, self.magic, self.sequence, payload)?;
        let reply = match self.carriage {
            Carriage::Hid => {
                if self.link.max_packet_len() < 64 {
                    return Err(Error::Unsupported("EON HID requires 64-byte reports"));
                }
                self.link.send(&packet::hid_request(&request)?).await?;
                self.receive_hid().await?
            }
            Carriage::Ble => {
                let chunk_size = self.link.max_packet_len().min(20);
                if chunk_size == 0 {
                    return Err(invalid("BLE link has zero packet capacity"));
                }
                let frame = packet::ble_request(&request);
                let mut response = None;
                // A bad BLE CRC does not complete an exchange. Purge and retransmit
                // exactly the same command and sequence, for at most three attempts.
                for _ in 0..3 {
                    for chunk in frame.chunks(chunk_size) {
                        self.clock.sleep(Duration::from_millis(50)).await;
                        self.link.send(chunk).await?;
                    }
                    if let Some(bytes) = self.receive_ble().await? {
                        response = Some(bytes);
                        break;
                    }
                    self.link.purge().await?;
                }
                response.ok_or_else(|| invalid("HDLC CRC-32 mismatch after three attempts"))?
            }
        };
        if packet::message_size(&reply)? != reply.len() {
            return Err(invalid("reply message length mismatch"));
        }
        if Reader::new(&reply).u16_le(6)? != self.sequence {
            return Err(invalid("reply sequence mismatch"));
        }
        let magic = Reader::new(&reply).u32_le(2)?;
        if command == INIT {
            self.magic = (magic & 0xffff_0000) | 5;
        } else if Reader::new(&reply).u16_le(0)? != command || magic != self.magic.wrapping_add(5) {
            return Err(invalid("reply command or session magic mismatch"));
        }
        self.sequence = self.sequence.wrapping_add(1);
        Ok(reply
            .get(packet::HEADER_SIZE..)
            .ok_or_else(|| invalid("reply header"))?
            .to_vec())
    }

    async fn receive_hid(&mut self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        loop {
            let report = self.link.receive(RESPONSE_TIMEOUT).await?;
            let payload = packet::hid_payload(&report)?;
            bytes.extend_from_slice(payload);
            if bytes.len() >= packet::HEADER_SIZE {
                let size = packet::message_size(&bytes)?;
                if bytes.len() > size {
                    return Err(invalid("HID reply exceeds declared size"));
                }
                if bytes.len() == size {
                    return Ok(bytes);
                }
            }
            if payload.len() < 62 {
                return Err(invalid("short HID report before complete reply"));
            }
        }
    }

    async fn receive_ble(&mut self) -> Result<Option<Vec<u8>>> {
        let mut decoder = packet::BleDecoder::default();
        // Includes pre-frame noise and empty notifications in a finite receive budget.
        for _ in 0..8192 {
            let bytes = self.link.receive(RESPONSE_TIMEOUT).await?;
            for (offset, byte) in bytes.iter().copied().enumerate() {
                if let Some(frame) = decoder.push(byte)? {
                    if bytes
                        .get(offset.saturating_add(1)..)
                        .is_some_and(|tail| tail.iter().any(|&b| b != 0x7e))
                    {
                        return Err(invalid("unsolicited bytes after BLE reply"));
                    }
                    return Ok(match frame {
                        packet::Frame::Message(bytes) => Some(bytes),
                        packet::Frame::BadChecksum => None,
                    });
                }
            }
        }
        Err(invalid("BLE reply receive budget exhausted"))
    }
}

fn path_payload(path: &str) -> Vec<u8> {
    let mut bytes = 0u32.to_le_bytes().to_vec();
    bytes.extend_from_slice(path.as_bytes());
    bytes.push(0);
    bytes
}
