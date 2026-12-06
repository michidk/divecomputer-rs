//! Deep Six Excursion / Crest / Genesis / Scorpena binary BLE sessions.
//! Source: <https://michidk.github.io/divecomputer-rs/spec/families/deepsix-excursion.html>.
//! `FrameLink` assembles complete frames from a transparent notification byte stream.
#![forbid(unsafe_code)]
mod log;
use alloc::{collections::BTreeSet, format, vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    checksum::Sum8,
    dive::RawDive,
    transport::{Clock, PacketLink},
};
mod stream;
pub use log::parse;
pub use stream::FrameLink;
/// Primary BLE service observed in Excursion-family GATT discovery captures.
/// See the specification's transport parameters; successful downloads remain unverified.
pub const SERVICE_UUID: &str = "f000ffe0-ab12-45ec-84c8-46483f4626e9";
/// Bidirectional BLE characteristic for host writes and device notifications.
/// Captures advertise read, write, write without response and notify properties.
pub const CHARACTERISTIC_UUID: &str = "f000ffe1-ab12-45ec-84c8-46483f4626e9";
fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Deep Six: {message}"))
}
/// Encodes a request with complemented sum8 and a one-byte payload length.
/// # Errors
/// Payload exceeds 255 bytes.
pub fn encode_frame(group: u8, command: u8, direction: u8, payload: &[u8]) -> Result<Vec<u8>> {
    let mut frame = vec![
        group,
        command,
        direction,
        u8::try_from(payload.len()).map_err(|_| invalid("payload length"))?,
    ];
    frame.extend_from_slice(payload);
    frame.push(Sum8::of(&frame).inverted());
    Ok(frame)
}
/// Checks complete response framing, echoed fields and complemented sum8.
/// # Errors
/// Wrong group/command/direction, byte count or checksum.
pub fn decode_frame(frame: &[u8], group: u8, command: u8, direction: u8) -> Result<&[u8]> {
    let r = Reader::new(frame);
    let length = usize::from(r.u8(3)?);
    if frame.len() != length.saturating_add(5)
        || r.u8(0)?
            != group
                .checked_add(1)
                .ok_or_else(|| invalid("response group overflow"))?
        || r.u8(1)? != command
        || r.u8(2)? != direction
        || Sum8::of(frame).value() != 255
    {
        return Err(invalid("response header, length or checksum"));
    }
    r.slice(4, length)
}
/// Identity strings/bytes returned by the device.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Raw hardware identifier; its fields are undocumented.
    pub hardware: [u8; 6],
    /// Six software-version ASCII bytes.
    pub software: [u8; 6],
    /// Full twelve serial response bytes, including the nine decimal digits at 3..12.
    pub serial: [u8; 12],
}
/// Why a sequential download ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DownloadOutcome {
    /// All new dives delivered or fingerprint reached.
    Complete,
    /// Caller cancelled between requests.
    Cancelled,
    /// Consumer stopped delivery.
    Stopped,
}
/// A runtime-independent connection with a caller-selected profile allocation limit.
pub struct Excursion<P, C> {
    link: P,
    clock: C,
    identity: Option<Identity>,
    max_profile: usize,
}
impl<P: PacketLink, C: Clock> Excursion<P, C> {
    /// Waits 300 ms, purges stale notifications and loads settings before requests.
    /// `max_profile` bounds one downloaded profile in bytes and must be nonzero.
    /// # Errors
    /// Invalid limit, MTU too small for requests, framing or transport failure.
    pub async fn connect(mut link: P, clock: C, max_profile: usize) -> Result<Self> {
        if max_profile == 0 || link.max_packet_len() < 11 {
            return Err(invalid("profile limit or write capacity"));
        }
        clock.sleep(Duration::from_millis(300)).await;
        link.purge().await?;
        let mut this = Self {
            link,
            clock,
            identity: None,
            max_profile,
        };
        if !this.command(0xb0, 0x28, 0, &[]).await?.is_empty() {
            return Err(invalid("settings-load response"));
        }
        Ok(this)
    }
    async fn command(
        &mut self,
        group: u8,
        command: u8,
        direction: u8,
        payload: &[u8],
    ) -> Result<Vec<u8>> {
        let frame = encode_frame(group, command, direction, payload)?;
        if frame.len() > self.link.max_packet_len() {
            return Err(invalid("write exceeds link capacity"));
        }
        self.link.send(&frame).await?;
        let reply = self.link.receive(Duration::from_secs(3)).await?;
        Ok(decode_frame(&reply, group, command, direction)?.to_vec())
    }
    /// Reads all documented device identity responses and chooses firmware indexing later.
    /// # Errors
    /// Incorrect identity lengths, malformed serial digits or response/transport errors.
    pub async fn identify(&mut self) -> Result<Identity> {
        let hardware = self.command(0xa0, 1, 1, &[]).await?;
        let software = self.command(0xa0, 2, 1, &[]).await?;
        let serial = self.command(0xa0, 3, 1, &[]).await?;
        if hardware.len() != 6
            || software.len() != 6
            || serial.len() != 12
            || !serial
                .get(3..12)
                .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
        {
            return Err(invalid("identity length or serial digits"));
        }
        let identity = Identity {
            hardware: Reader::new(&hardware).field(0)?,
            software: Reader::new(&software).field(0)?,
            serial: Reader::new(&serial).field(0)?,
        };
        self.identity = Some(identity.clone());
        Ok(identity)
    }
    /// Sets the device clock and stores settings, validating both echoes.
    /// # Errors
    /// Year outside 2000..2255, wrong echo or response/transport errors.
    pub async fn set_time(&mut self, time: jiff::civil::DateTime) -> Result<()> {
        let year =
            u8::try_from(time.year().saturating_sub(2000)).map_err(|_| invalid("clock year"))?;
        let date = [year, time.month().unsigned_abs(), time.day().unsigned_abs()];
        let clock = [
            time.hour().unsigned_abs(),
            time.minute().unsigned_abs(),
            time.second().unsigned_abs(),
        ];
        if self.command(0xb0, 1, 0, &date).await? != date
            || self.command(0xb0, 3, 0, &clock).await? != clock
        {
            return Err(invalid("clock echo"));
        }
        if !self.command(0xb0, 0x27, 0, &[0]).await?.is_empty() {
            return Err(invalid("settings-store response"));
        }
        Ok(())
    }
    /// Downloads newest first with six-byte date/time fingerprints.
    /// # Errors
    /// Identify first, wrong fingerprints, invalid headers/indices, empty chunks or I/O errors.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut cancelled: impl FnMut() -> bool,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        if fingerprint.is_some_and(|fp| fp.len() != 6) {
            return Err(invalid("fingerprint must have six bytes"));
        }
        let identity = self
            .identity
            .as_ref()
            .ok_or_else(|| invalid("identify before download"))?;
        let modern =
            identity.software.starts_with(b"D01") && Reader::new(&identity.software).u8(4)? >= b'6';
        if cancelled() {
            return Ok(DownloadOutcome::Cancelled);
        }
        let count = if modern {
            let data = self.command(0xc0, 5, 1, &[]).await?;
            if data.len() != 2 {
                return Err(invalid("dive count length"));
            }
            Reader::new(&data).u16_le(0)?
        } else {
            let data = self.command(0xa0, 4, 1, &[0, 0]).await?;
            if data.len() != 2 {
                return Err(invalid("last dive length"));
            }
            Reader::new(&data).u16_le(0)?
        };
        let mut index = if modern && count > 0 {
            let data = self.command(0xc0, 6, 1, &[]).await?;
            if data.len() != 4 {
                return Err(invalid("newest index length"));
            }
            u32::from(Reader::new(&data).u16_le(0)?)
        } else {
            u32::from(count)
        };
        let mut seen = BTreeSet::new();
        for position in 0..count {
            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            if !seen.insert(index) {
                return Err(invalid("cyclic dive index"));
            }
            let number = u16::try_from(index)
                .map_err(|_| invalid("dive index exceeds header request range"))?;
            let header = self.command(0xc0, 2, 1, &number.to_le_bytes()).await?;
            let r = Reader::new(&header);
            if header.len() < 128
                || if modern {
                    header.len() != usize::from(r.u8(2)?)
                } else {
                    header.len() != 156
                }
            {
                return Err(invalid("dive header length"));
            }
            let fp = r.slice(12, 6)?.to_vec();
            if fingerprint == Some(fp.as_slice()) {
                break;
            }
            let length = usize::try_from(r.u32_le(8)?).map_err(|_| invalid("profile length"))?;
            if length > self.max_profile {
                return Err(invalid("profile exceeds caller limit"));
            }
            let Some(data) = self.profile(number, header, length, &mut cancelled).await? else {
                return Ok(DownloadOutcome::Cancelled);
            };

            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            if on_dive(RawDive::new(fp, data)).is_break() {
                return Ok(DownloadOutcome::Stopped);
            }
            if position.saturating_add(1) < count {
                if cancelled() {
                    return Ok(DownloadOutcome::Cancelled);
                }
                index = if modern {
                    let data = self.command(0xc0, 8, 1, &index.to_le_bytes()).await?;
                    if data.len() != 4 {
                        return Err(invalid("previous index length"));
                    }
                    Reader::new(&data).u32_le(0)?
                } else {
                    index
                        .checked_sub(1)
                        .ok_or_else(|| invalid("legacy dive index underflow"))?
                };
            }
        }
        Ok(DownloadOutcome::Complete)
    }
    async fn profile(
        &mut self,
        number: u16,
        header: Vec<u8>,
        length: usize,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Vec<u8>>> {
        let mut data = header;
        let mut offset = 0usize;
        while offset < length {
            if cancelled() {
                return Ok(None);
            }
            let mut payload = Vec::from(number.to_le_bytes());
            payload.extend_from_slice(
                &u32::try_from(offset)
                    .map_err(|_| invalid("profile offset"))?
                    .to_le_bytes(),
            );
            let chunk = self.command(0xc0, 3, 1, &payload).await?;
            if chunk.is_empty() {
                return Err(invalid("empty profile chunk"));
            }
            let count = chunk.len().min(length.saturating_sub(offset));
            data.extend_from_slice(
                chunk
                    .get(..count)
                    .ok_or_else(|| invalid("profile chunk bounds"))?,
            );
            offset = offset
                .checked_add(count)
                .ok_or_else(|| invalid("profile offset overflow"))?;
        }
        Ok(Some(data))
    }
    /// Returns the packet link for disconnection; no logout command is documented.
    pub fn close(self) -> P {
        self.link
    }
    /// Borrows the injected clock, e.g. to inspect a virtual clock after a replay.
    pub const fn clock(&self) -> &C {
        &self.clock
    }
}
