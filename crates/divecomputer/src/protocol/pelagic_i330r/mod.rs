//! Aqualung i330R and Apeks DSX BLE download sessions and pure parsing.
//!
//! Source: <https://michidk.github.io/divecomputer-rs/spec/families/pelagic-i330r.html>.
//! Enable `pelagic-i330r`. Supply a connected packet link with notifications enabled.
//! Characteristic UUIDs follow the BLE transport table; hardware confirmation remains open.
//! Each notification must contain exactly one complete protocol packet.
mod log;
use crate::bytes::bcd;
use crate::error::invalid;
pub use crate::protocol::pelagic_veo250::common::DownloadOutcome;
use crate::protocol::pelagic_veo250::common::distance;
use crate::{
    Error, Result,
    bytes::Reader,
    checksum::{CRC_8_MSB_0X12, CRC_16_IBM_3740},
    dive::RawDive,
    transport::{Clock, PacketLink},
};
use alloc::{vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
pub use log::parse;

/// Service UUID documented in the BLE transport table, with likely confidence.
pub const SERVICE_UUID: &str = "ca7b0001-f785-4c38-b599-c7c5fbadb034";
/// Host write characteristic documented in the BLE transport table.
pub const WRITE_UUID: &str = "ca7b0003-f785-4c38-b599-c7c5fbadb034";
/// Device notification characteristic documented in the BLE transport table.
pub const NOTIFY_UUID: &str = "ca7b0002-f785-4c38-b599-c7c5fbadb034";

/// Device model reported by wake-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Aqualung i330R wrist computer, 4744.
    I330r,
    /// Aqualung i330R console, 474D.
    I330rConsole,
    /// Apeks DSX, 4741.
    Dsx,
}
impl Model {
    /// Validates a model code reported by wake-up or retained in a raw backup.
    ///
    /// # Errors
    /// Rejects codes outside the i330R, console and DSX model set.
    pub fn from_code(code: u16) -> Result<Self> {
        match code {
            0x4744 => Ok(Self::I330r),
            0x474d => Ok(Self::I330rConsole),
            0x4741 => Ok(Self::Dsx),
            _ => Err(Error::Unsupported("i330R wake-up model")),
        }
    }

    /// Numeric model code.
    #[must_use]
    pub const fn code(self) -> u16 {
        match self {
            Self::I330r => 0x4744,
            Self::I330rConsole => 0x474d,
            Self::Dsx => 0x4741,
        }
    }
    fn layout(self) -> Layout {
        if self == Self::Dsx {
            Layout {
                log_begin: 0x0080_0000,
                log_end: 0x0088_0000,
                entry: 512,
                profile_begin: 0x0100_0000,
                end: 0x0200_0000,
            }
        } else {
            Layout {
                log_begin: 0x0010_2000,
                log_end: 0x0010_6000,
                entry: 64,
                profile_begin: 0x0010_a000,
                end: 0x0040_0000,
            }
        }
    }
}
#[derive(Clone, Copy)]
struct Layout {
    log_begin: u32,
    log_end: u32,
    entry: u32,
    profile_begin: u32,
    end: u32,
}
/// A validated received packet, borrowing its payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Packet<'a> {
    /// Device flags; high two bits set indicate the final status.
    pub flags: u8,
    /// Echoed command code.
    pub command: u8,
    /// Payload with length checked against the complete notification.
    pub payload: &'a [u8],
}
/// Encodes a complete packet with CRC-8, rejecting payloads above 255 bytes.
/// # Errors
/// Payload exceeds the protocol's length byte.
pub fn encode_packet(flags: u8, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
    let length =
        u8::try_from(payload.len()).map_err(|_| invalid("i330R payload exceeds 255 bytes"))?;
    let mut packet = vec![0xcd, flags, command, 0, length];
    packet.extend_from_slice(payload);
    let checksum = CRC_8_MSB_0X12.checksum(&packet);
    *packet
        .get_mut(3)
        .ok_or_else(|| invalid("packet CRC field"))? = checksum;
    Ok(packet)
}
/// Validates start, exact length, command echo and CRC without modifying input.
/// # Errors
/// Missing header, length mismatch, wrong command/start or CRC.
pub fn decode_packet(data: &[u8], command: u8) -> Result<Packet<'_>> {
    let reader = Reader::new(data);
    if reader.u8(0)? != 0xcd || reader.u8(2)? != command {
        return Err(invalid("i330R start or command echo"));
    }
    let length = usize::from(reader.u8(4)?);
    if data.len() != length.saturating_add(5) {
        return Err(invalid("i330R notification length"));
    }
    let mut digest = CRC_8_MSB_0X12.digest();
    digest.update(reader.slice(0, 3)?);
    digest.update(&[0]);
    digest.update(
        data.get(4..)
            .ok_or_else(|| invalid("packet CRC coverage"))?,
    );
    if digest.finalize() != reader.u8(3)? {
        return Err(invalid("i330R packet CRC"));
    }
    Ok(Packet {
        flags: reader.u8(1)?,
        command,
        payload: reader.slice(5, length)?,
    })
}
/// Model, serial and raw wake-up identity.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Wake-up model selection.
    pub model: Model,
    /// Serial decoded from the CRC-checked calibration record.
    pub serial: u32,
    /// The full identity bytes.
    pub record: [u8; 16],
}
/// Sequential authenticated BLE session with explicit credential persistence.
pub struct I330r<P, C> {
    link: P,
    clock: C,
    authorized: bool,
    pairing_attempts: u8,
    identity: Option<Identity>,
    map: Option<Vec<u8>>,
}
impl<P: PacketLink, C: Clock> I330r<P, C> {
    /// Wraps a connected link, discarding stale notifications.
    /// # Errors
    /// Transport purge failure or MTU too small for the 21-byte access-code frame.
    pub async fn connect(mut link: P, clock: C) -> Result<Self> {
        if link.max_packet_len() < 21 {
            return Err(Error::Unsupported(
                "i330R requires writes of at least 21 bytes",
            ));
        }
        link.purge().await?;
        Ok(Self {
            link,
            clock,
            authorized: false,
            pairing_attempts: 0,
            identity: None,
            map: None,
        })
    }
    async fn exchange(
        &mut self,
        flags: u8,
        command: u8,
        payload: &[u8],
        expected: usize,
        status: u8,
    ) -> Result<Vec<u8>> {
        if expected > 4096 {
            return Err(invalid("i330R command response limit"));
        }
        let frame = encode_packet(flags, command, payload)?;
        if frame.len() > self.link.max_packet_len() {
            return Err(invalid("i330R write exceeds negotiated MTU"));
        }
        self.link.send(&frame).await?;
        let mut data = Vec::new();
        // Bound empty or one-byte data notifications as well as aggregate bytes.
        for _ in 0..expected.saturating_add(2) {
            let notification = self.link.receive(Duration::from_secs(3)).await?;
            let packet = decode_packet(&notification, command)?;
            if packet.flags & 0xc0 == 0xc0 {
                let code = packet
                    .payload
                    .first()
                    .copied()
                    .ok_or_else(|| invalid("i330R empty status"))?;
                if code != status {
                    return Err(Error::Rejected { command, code });
                }
                if data.len() != expected {
                    return Err(invalid("i330R total response length"));
                }
                return Ok(data);
            }
            if packet.payload.is_empty() {
                return Err(invalid("i330R empty data packet"));
            }
            let length = data
                .len()
                .checked_add(packet.payload.len())
                .filter(|&n| n <= expected)
                .ok_or_else(|| invalid("i330R response exceeds expected length"))?;
            data.reserve(length.saturating_sub(data.len()));
            data.extend_from_slice(packet.payload);
        }
        Err(invalid("i330R missing final status"))
    }
    /// Presents a nonzero stored access code. Invalid access is `Rejected` with code 13.
    /// Call [`Self::pair`] to obtain credentials when needed, then retry authorization.
    /// # Errors
    /// Zero credentials, rejection, framing or transport errors.
    pub async fn authorize(&mut self, code: &[u8; 16]) -> Result<()> {
        self.authorized = false;
        self.identity = None;
        self.map = None;
        if code.iter().all(|&b| b == 0) {
            return Err(invalid("pair before authorizing a zero access code"));
        }
        self.exchange(0x40, 0xfa, &[0; 9], 0, 1).await?;
        self.exchange(0x80, 0xfa, code, 0, 2).await?;
        self.authorized = true;
        Ok(())
    }
    /// Performs PIN pairing and returns the access code for caller-owned secure storage.
    /// PIN bytes are six numeric digit values in 0..=9, including leading zeros.
    /// At most three PIN attempts are allowed per session.
    /// # Errors
    /// Invalid PIN digits, device rejection, wrong response length, framing or I/O errors.
    pub async fn pair(&mut self, pin: &[u8; 6]) -> Result<[u8; 16]> {
        if pin.iter().any(|&d| d > 9) {
            return Err(invalid("PIN digit outside 0..9"));
        }
        self.pair_with(|| core::future::ready(Ok(*pin))).await
    }
    /// Starts pairing, then requests the displayed PIN from the host asynchronously.
    /// The callback runs after the zero-code access exchange and before PIN submission.
    /// Digits must be six numeric values in 0..=9; cancellation is returned as an error.
    /// No credentials are persisted by this session.
    ///
    /// # Errors
    /// Callback cancellation, invalid digits, attempt limit, device rejection or I/O.
    pub async fn pair_with<F: Future<Output = Result<[u8; 6]>>>(
        &mut self,
        request_pin: impl FnOnce() -> F,
    ) -> Result<[u8; 16]> {
        if self.pairing_attempts >= 3 {
            return Err(invalid("i330R pairing attempt limit"));
        }
        self.pairing_attempts = self.pairing_attempts.saturating_add(1);
        self.authorized = false;
        self.identity = None;
        self.map = None;
        self.exchange(0x40, 0xfa, &[0; 9], 0, 1).await?;
        match self.exchange(0x80, 0xfa, &[0; 16], 0, 2).await {
            Ok(_)
            | Err(Error::Rejected {
                command: 0xfa,
                code: 13,
            }) => {}
            Err(error) => return Err(error),
        }
        let pin = request_pin().await?;
        if pin.iter().any(|&digit| digit > 9) {
            return Err(invalid("PIN digit outside 0..9"));
        }
        self.exchange(0x40, 0xfb, &[0; 9], 0, 1).await?;
        let data = self.exchange(0x80, 0xfb, &pin, 16, 2).await?;
        Reader::new(&data).field(0)
    }
    /// Wakes the device in read-only mode, authenticates, checks calibration and flash map.
    /// # Errors
    /// Authorization required, unknown model/layout, CRC, serial, framing or I/O errors.
    pub async fn identify(&mut self) -> Result<Identity> {
        if !self.authorized {
            return Err(invalid("authorize before identify"));
        }
        let record = self
            .exchange(0x40, 0x21, &[0, 0, 0, 0, 12, 0, 0, 0, 0], 16, 2)
            .await?;
        let record = Reader::new(&record).field::<16>(0)?;
        let model = Model::from_code(Reader::new(&record).u16_be(12)?)?;
        let mut authentication = [0; 9];
        authentication
            .get_mut(..4)
            .ok_or_else(|| invalid("authentication payload"))?
            .copy_from_slice(if model == Model::Dsx {
                &[255; 4]
            } else {
                b"701U"
            });
        self.exchange(0x40, 0x97, &authentication, 0, 1).await?;
        let calibration = self
            .exchange(0x40, 0x27, &[0, 0, 0, 0, 0, 1, 0, 0, 0], 256, 2)
            .await?;
        check_record(&calibration)?;
        let serial = u32::from(bcd(Reader::new(&calibration).u8(14)?)?)
            .saturating_mul(10000)
            .saturating_add(u32::from(bcd(Reader::new(&calibration).u8(13)?)?).saturating_mul(100))
            .saturating_add(u32::from(bcd(Reader::new(&calibration).u8(12)?)?));
        let map = self.exchange(0x40, 0x2f, &[0; 9], 256, 2).await?;
        check_record(&map)?;
        let layout = model.layout();
        if Reader::new(&map).u32_le(0x50)? != layout.log_begin
            || Reader::new(&map).u32_le(0x54)?.checked_add(1) != Some(layout.log_end)
            || Reader::new(&map).u32_le(0x70)? != layout.profile_begin
            || Reader::new(&map).u32_le(0x74)?.checked_add(1) != Some(layout.end)
        {
            return Err(Error::Unsupported("i330R flash-map layout bounds"));
        }
        let identity = Identity {
            model,
            serial,
            record,
        };
        self.identity = Some(identity.clone());
        self.map = Some(map);
        Ok(identity)
    }
    async fn flash(&mut self, address: u32, length: u32, end: u32) -> Result<Vec<u8>> {
        if length == 0 || length > 4096 || address.checked_add(length).is_none_or(|n| n > end) {
            return Err(invalid("i330R flash request bounds"));
        }
        let mut payload = Vec::from(address.to_le_bytes());
        payload.extend_from_slice(&length.to_le_bytes());
        payload.push(0);
        for attempt in 0..4 {
            let result = self
                .exchange(
                    0,
                    0x0d,
                    &payload,
                    usize::try_from(length).map_err(|_| invalid("flash length"))?,
                    2,
                )
                .await;
            match result {
                Err(Error::Timeout | Error::Protocol(_)) if attempt < 3 => {
                    self.clock.sleep(Duration::from_secs(1)).await;
                    self.link.purge().await?;
                }
                other => return other,
            }
        }
        Err(invalid("flash retry limit"))
    }
    /// Downloads records with complete logbook entries as fingerprints.
    /// Cancellation is checked before each flash request and consumer invocation.
    /// # Errors
    /// Identify first, wrong fingerprint size, invalid pointers, framing or transport failures.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut cancelled: impl FnMut() -> bool,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let identity = self
            .identity
            .as_ref()
            .ok_or_else(|| invalid("identify before download"))?;
        let model = identity.model;
        let layout = model.layout();
        let map = self
            .map
            .as_ref()
            .ok_or_else(|| invalid("missing flash map"))?;
        let entry_size = usize::try_from(layout.entry).map_err(|_| invalid("entry size"))?;
        if fingerprint.is_some_and(|value| value.len() != entry_size) {
            return Err(invalid("i330R fingerprint length"));
        }
        let map = map.clone();
        let Some(entries) = self
            .logbook(model, layout, &map, fingerprint, &mut cancelled)
            .await?
        else {
            return Ok(DownloadOutcome::Cancelled);
        };
        let mut remaining = layout.end.saturating_sub(layout.profile_begin);
        let mut previous = None;
        let profile = crate::ring::Ring::new(layout.profile_begin, layout.end)?;
        for entry in entries {
            let first = Reader::new(&entry).u32_le(8)?;
            let last = Reader::new(&entry).u32_le(12)?;
            let size = distance(layout.profile_begin, layout.end, first, last, true)?;
            let last = if last == layout.end {
                layout.profile_begin
            } else {
                last
            };
            let gap = distance(
                layout.profile_begin,
                layout.end,
                last,
                previous.unwrap_or(last),
                false,
            )?;
            let occupied = size
                .checked_add(gap)
                .ok_or_else(|| invalid("profile occupied length"))?;
            if occupied > remaining {
                break;
            }
            remaining = remaining.saturating_sub(occupied);
            previous = Some(first);
            let mut data = entry.clone();
            let mut left = size;
            let mut cursor = first;
            while left > 0 {
                if cancelled() {
                    return Ok(DownloadOutcome::Cancelled);
                }
                let count = left.min(4096).min(layout.end.saturating_sub(cursor));
                data.extend(self.flash(cursor, count, layout.end).await?);
                left = left.saturating_sub(count);
                cursor = profile.increment(cursor, count)?;
            }
            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            if on_dive(RawDive::new(entry, data)).is_break() {
                return Ok(DownloadOutcome::Stopped);
            }
        }
        Ok(DownloadOutcome::Complete)
    }
    async fn logbook(
        &mut self,
        model: Model,
        layout: Layout,
        map: &[u8],
        fingerprint: Option<&[u8]>,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Vec<Vec<u8>>>> {
        let first = if model == Model::Dsx {
            Reader::new(map).u32_le(0x58)?
        } else {
            layout.log_begin
        };
        let last = if model == Model::Dsx {
            Reader::new(map).u32_le(0x5c)?
        } else {
            Reader::new(map)
                .u32_le(0x5c)?
                .checked_add(1)
                .ok_or_else(|| invalid("i330R logbook end overflow"))?
        };
        let last = if last == layout.log_end {
            layout.log_begin
        } else {
            last
        };
        if first.checked_rem(layout.entry) != Some(0) || last.checked_rem(layout.entry) != Some(0) {
            return Err(invalid("i330R logbook alignment"));
        }
        let span = distance(layout.log_begin, layout.log_end, first, last, true)?;
        let mut cursor = if model == Model::Dsx { last } else { first };
        let ring = crate::ring::Ring::new(layout.log_begin, layout.log_end)?;
        let mut entries = Vec::new();
        for _ in 0..span
            .checked_div(layout.entry)
            .ok_or_else(|| invalid("zero entry size"))?
        {
            if cancelled() {
                return Ok(None);
            }
            if model == Model::Dsx {
                cursor = ring.decrement(cursor, layout.entry)?;
            }
            let entry = self.flash(cursor, layout.entry, layout.end).await?;
            if model != Model::Dsx {
                cursor = ring.increment(cursor, layout.entry)?;
            }
            if entry.iter().all(|&b| b == 255) {
                continue;
            }
            if fingerprint == Some(entry.as_slice()) {
                break;
            }
            entries.push(entry);
        }
        Ok(Some(entries))
    }
    /// Returns the link for caller-owned BLE disconnection. No quit command is defined.
    pub fn close(self) -> P {
        self.link
    }
}
fn check_record(data: &[u8]) -> Result<()> {
    let reader = Reader::new(data);
    if data.len() != 256 || CRC_16_IBM_3740.checksum(reader.slice(0, 254)?) != reader.u16_be(254)? {
        return Err(invalid("calibration/flash-map CRC16"));
    }
    Ok(())
}
