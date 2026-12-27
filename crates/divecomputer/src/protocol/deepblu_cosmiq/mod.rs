//! Deepblu COSMIQ+ sequential downloads and pure log parsing.
//!
//! Implements the [family specification](https://michidk.github.io/divecomputer-rs/spec/families/deepblu-cosmiq.html).
//! The caller supplies a byte stream. BLE roles are discovered within the documented
//! service; exact characteristic UUIDs vary in confidence by model generation.
//! Raw records are header + profile.

use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{Error, Result, dive::RawDive, transport::ByteStream};
use alloc::vec::Vec;
use core::{ops::ControlFlow, time::Duration};

pub mod packet;
mod parser;
pub use parser::{parse, parse_with_density};

/// BLE service UUID (Transport parameters); characteristic roles are discovered.
pub const SERVICE_UUID: &str = "6e400001-b5a3-f393-e0a9-e50e24dcca9e";

/// Header bytes (Dive data format).
pub const HEADER_SIZE: usize = 36;
/// Fingerprint bytes at header offsets 6 through 11 (Download procedure).
pub const FINGERPRINT_SIZE: usize = 6;
/// Response timeout per byte-stream read (Transport parameters).
const RESPONSE_TIMEOUT: Duration = Duration::from_millis(1000);
// Command values from the Commands table.
const FIRMWARE: u8 = 0x58;
const MAC: u8 = 0x5a;
const COUNT: u8 = 0x40;
const HEADER: u8 = 0x41;
const HEADER_DATA: u8 = 0x42;
const PROFILE: u8 = 0x43;
const PROFILE_DATA: u8 = 0x44;

/// Device identity from firmware and MAC commands; model has no numeric code.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Firmware version, lower six bits of the reported byte.
    pub firmware: u8,
    /// Complete Bluetooth MAC bytes in device order.
    pub mac: [u8; 6],
    /// Conventional serial derived from the first four MAC bytes, little endian.
    pub serial: u32,
}

/// Sequential COSMIQ request/response session over an already connected byte stream.
/// A failed operation poisons the session because streamed responses may remain unread.
pub struct Session<S> {
    stream: S,
    identity: Option<Identity>,
    failed: bool,
}

impl<S: ByteStream> Session<S> {
    /// Creates a session without I/O. [`identify`](Self::identify) purges stale input.
    #[must_use]
    pub const fn new(stream: S) -> Self {
        Self {
            stream,
            identity: None,
            failed: false,
        }
    }

    /// Purges the stream, then reads firmware and MAC in that order.
    ///
    /// # Errors
    /// Returns transport or malformed-response errors. Identify once per session;
    /// reconnect after an error.
    pub async fn identify(&mut self) -> Result<Identity> {
        self.check()?;
        if self.identity.is_some() {
            return Err(invalid("already identified"));
        }
        let result = self.identify_inner().await;
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    async fn identify_inner(&mut self) -> Result<Identity> {
        self.stream.purge().await?;
        let firmware = self.exchange(FIRMWARE, &[0]).await?;
        let [firmware] = firmware.as_slice() else {
            return Err(invalid("firmware response must be one byte"));
        };
        let firmware = *firmware & 0x3f;
        let mac = self.exchange(MAC, &[0]).await?;
        let mac: [u8; 6] = mac
            .as_slice()
            .try_into()
            .map_err(|_| invalid("MAC response must be six bytes"))?;
        let serial = mac
            .first_chunk::<4>()
            .map(|bytes| u32::from_le_bytes(*bytes))
            .ok_or_else(|| invalid("MAC serial"))?;
        let identity = Identity {
            firmware,
            mac,
            serial,
        };
        self.identity = Some(identity.clone());
        Ok(identity)
    }

    /// Reads the number of stored dives, from 0 through 255.
    ///
    /// # Errors
    /// Requires successful identification; rejects malformed replies and failed sessions.
    pub async fn count(&mut self) -> Result<u8> {
        self.ready()?;
        let result = self.count_inner().await;
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    async fn count_inner(&mut self) -> Result<u8> {
        let response = self.exchange(COUNT, &[0]).await?;
        let [count] = response.as_slice() else {
            return Err(invalid("count response must be one byte"));
        };
        Ok(*count)
    }

    /// Collects headers newest first, stopping at a known six-byte fingerprint, then
    /// downloads their profiles. A callback break stops before the next profile request.
    /// A zero-length profile is allowed. Profile byte counts must be divisible by four.
    ///
    /// # Errors
    /// Requires identification. Rejects wrong fingerprints, commands, lengths,
    /// non-progressing streams, malformed frames and transport failures.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        self.ready()?;
        if fingerprint.is_some_and(|value| value.len() != FINGERPRINT_SIZE) {
            return Err(invalid("fingerprint must contain six bytes"));
        }
        let result = self
            .download_inner(fingerprint, &mut |dive| delivery.push(dive))
            .await;
        if result.is_err() {
            self.failed = true;
        }
        result.map(|()| delivery.finish())
    }

    async fn download_inner(
        &mut self,
        fingerprint: Option<&[u8]>,
        on_dive: &mut impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        let count = self.count_inner().await?;
        let mut headers = Vec::new();
        for number in 1..=count {
            let size = self.exchange(HEADER, &[number]).await?;
            if size.as_slice() != [36] {
                return Err(invalid("header size must be 36"));
            }
            let header = self.receive_data(HEADER_DATA, HEADER_SIZE).await?;
            let fp = header
                .get(6..12)
                .ok_or_else(|| invalid("header fingerprint"))?;
            if fingerprint == Some(fp) {
                break;
            }
            headers.push((number, header));
        }
        for (number, mut header) in headers {
            let size = self.exchange(PROFILE, &[number]).await?;
            let [high, low] = size.as_slice() else {
                return Err(invalid("profile size must be two bytes"));
            };
            let size = usize::from(u16::from_be_bytes([*high, *low]));
            if size % 4 != 0 {
                return Err(invalid("profile size must be divisible by four"));
            }
            let data = self.receive_data(PROFILE_DATA, size).await?;
            let fp = header
                .get(6..12)
                .ok_or_else(|| invalid("header fingerprint"))?
                .to_vec();
            header.extend_from_slice(&data);
            if on_dive(RawDive::new(fp, header)).is_break() {
                break;
            }
        }
        Ok(())
    }

    /// Returns the stream for caller-controlled disconnection. No logout is known.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.stream
    }

    fn check(&self) -> Result<()> {
        if self.failed {
            Err(invalid("session failed; reconnect required"))
        } else {
            Ok(())
        }
    }

    fn ready(&self) -> Result<()> {
        self.check()?;
        if self.identity.is_none() {
            Err(invalid("identify before downloading"))
        } else {
            Ok(())
        }
    }

    async fn exchange(&mut self, command: u8, data: &[u8]) -> Result<Vec<u8>> {
        self.stream.write(&packet::encode(command, data)?).await?;
        self.receive(command).await
    }

    async fn receive(&mut self, command: u8) -> Result<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            // One-byte reads preserve coalesced lines without a second input buffer.
            let mut byte = [0];
            let read = self.stream.read(&mut byte, RESPONSE_TIMEOUT).await?;
            if read == 0 {
                return Err(Error::Disconnected);
            }
            if read != 1 {
                return Err(invalid("stream returned an impossible read length"));
            }
            line.extend_from_slice(&byte);
            if byte == *b"\n" {
                return packet::decode(&line, command);
            }
            if line.len() >= packet::MAX_LINE {
                return Err(invalid("unterminated or oversized frame"));
            }
        }
    }

    async fn receive_data(&mut self, command: u8, size: usize) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        while data.len() < size {
            let chunk = self.receive(command).await?;
            let total = data
                .len()
                .checked_add(chunk.len())
                .ok_or_else(|| invalid("stream size overflow"))?;
            if chunk.is_empty() || total > size {
                return Err(invalid(
                    "stream exceeds announced size or makes no progress",
                ));
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
}
