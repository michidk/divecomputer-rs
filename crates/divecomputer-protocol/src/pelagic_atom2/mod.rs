//! Pelagic Atom2 download and pure log decoding, with i770R L-HR support.
//!
//! Implements the factual specification in
//! [pelagic-atom2](https://michidk.github.io/divecomputer-rs/spec/families/pelagic-atom2.html)
//! and [pelagic-common](https://michidk.github.io/divecomputer-rs/spec/families/pelagic-common.html).
//! BLE notifications must be enabled by the caller. Serial line setup is described on
//! [`SerialLink`]. Download and parser validation use synthetic deterministic sessions;
//! no hardware capture is bundled with this module.
#![forbid(unsafe_code)]

mod link;
mod log;
mod model;

use alloc::{format, string::String, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    checksum::{Sum8, Sum16},
    dive::RawDive,
    transport::Clock,
};
pub use link::{
    Atom2Link, BleLink, Carriage, NOTIFY_UUID, SERVICE_UUID, SerialLink, VTX_NOTIFY_UUID,
    VTX_SERVICE_UUID, VTX_WRITE_UUID, VtxLink, WRITE_UUID,
};
pub use log::{parse, parse_i450t_freedive, parse_with_year};
use model::Layout;
pub use model::Model;

/// Version command (spec: "Commands").
const VERSION: u8 = 0x84;
/// BLE access handshake (spec: "BLE session start").
const ACCESS: u8 = 0xE5;
/// Small memory read (spec: "Commands").
const READ_SMALL: u8 = 0xB1;
/// Large memory read, below the high-memory base (spec: "Commands").
const READ_LARGE: u8 = 0xB8;
/// High memory, 256-byte pages relative to 0x40000 (spec: "High memory").
const READ_HIGH: u8 = 0xF6;
const ACK: u8 = 0x5A;
const NAK: u8 = 0xA5;

/// Identity returned by [`Atom2::identify`].
#[derive(Clone, Debug)]
pub struct Identity {
    model: Model,
    serial: String,
    version: [u8; 16],
    layout: Layout,
}
impl Identity {
    /// The selected model code and dive format.
    #[must_use]
    pub const fn model(&self) -> Model {
        self.model
    }
    /// Six decimal digits, preserving leading zeros.
    #[must_use]
    pub fn serial(&self) -> &str {
        &self.serial
    }
    /// The 16 bytes returned by command 84, including binary firmware fields.
    #[must_use]
    pub const fn version(&self) -> &[u8; 16] {
        &self.version
    }
}

/// Selects independent logbook rings. Fingerprints must come from the selected ring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Logbook {
    /// The standard per-model logbook.
    #[default]
    Primary,
    /// i450T's alternate 32-byte freedive logbook, with a shared profile ring.
    /// Its single-source layout still needs confirmation with hardware traffic.
    I450tFreedive,
}

impl Logbook {
    fn layout(self, identity: &Identity) -> Result<(Layout, u32)> {
        match self {
            Self::Primary => Ok((identity.layout, 0x40)),
            Self::I450tFreedive if identity.model.code() == 0x4641 => Ok((
                Layout {
                    log_begin: 0x0440,
                    log_end: 0x10c0,
                    entry_size: 32,
                    pointers: 2,
                    ..identity.layout
                },
                0xe0,
            )),
            Self::I450tFreedive => Err(Error::Unsupported(
                "alternate freedive logbook requires i450T",
            )),
        }
    }
}

/// Reason the download stopped. The session remains open and can be closed explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DownloadOutcome {
    /// All available new dives were delivered, or a stored fingerprint was reached.
    Complete,
    /// The cancellation callback requested termination between I/O operations.
    Cancelled,
    /// The consumer returned `ControlFlow::Break`.
    Stopped,
}

/// Sequential Atom2 session over either [`BleLink`] or [`SerialLink`].
#[derive(Debug)]
pub struct Atom2<L, C> {
    link: L,
    clock: C,
    advertised: Option<Advertised>,
    identity: Option<Identity>,
    cache: Option<(u32, Vec<u8>)>,
    reads: usize,
    selected_model: Option<Model>,
}
#[derive(Clone, Debug)]
struct Advertised {
    model: Model,
    serial: [u8; 6],
}

impl<L: Atom2Link, C: Clock> Atom2<L, C> {
    /// Starts a session, discarding stale input. Supply the BLE name for access control,
    /// or `None` for an already configured serial connection.
    ///
    /// # Errors
    /// Invalid BLE name, unsupported model, or transport purge failure.
    pub async fn connect(mut link: L, clock: C, advertised_name: Option<&str>) -> Result<Self> {
        let advertised = advertised_name.map(advertised).transpose()?;
        let vtx = advertised
            .as_ref()
            .is_some_and(|name| name.model.code() == 0x4557);
        if (link.carriage() == Carriage::VtxBle) != vtx {
            return Err(invalid(
                "VTX BLE requires its raw carriage and EW serial name",
            ));
        }
        link.purge().await?;
        Ok(Self {
            link,
            clock,
            advertised,
            identity: None,
            cache: None,
            reads: 0,
            selected_model: None,
        })
    }

    /// Reads version, performs the E5 BLE handshake, then reads device information.
    /// i770R selects L-HR: base 0x40000, exclusive end 0x640000, 16-byte entries.
    ///
    /// # Errors
    /// Unsupported version, identity disagreement, malformed serial, framing/checksum or
    /// transport failure. A bare A5 to E5 means that access control is not required.
    pub async fn identify(&mut self) -> Result<Identity> {
        let version = self.command(&[VERSION], 16, 1, ACK).await?;
        let version = *version
            .first_chunk::<16>()
            .ok_or_else(|| invalid("version length"))?;
        let (model, layout) = model::match_version(&version)?;
        self.selected_model = Some(model);
        self.cache = None;
        if let Some(name) = &self.advertised {
            if name.model != model {
                return Err(invalid("advertised model disagrees with version"));
            }
            if self.link.carriage() != Carriage::VtxBle {
                self.handshake().await?;
            }
        }
        let config = self.read_range(layout, 0, 16).await?;
        let config_model = word_be(&config, 8)?;
        if config_model != model.code() {
            return Err(invalid("device-info model disagrees with version"));
        }
        let a = u32::from(bcd(byte(&config, 10)?)?);
        let b = u32::from(bcd(byte(&config, 11)?)?);
        let c = u32::from(bcd(byte(&config, 12)?)?);
        let serial = format!("{a:02}{b:02}{c:02}");
        if let Some(name) = &self.advertised {
            if !name
                .serial
                .iter()
                .zip(serial.bytes())
                .all(|(&digit, ascii)| digit == ascii.saturating_sub(b'0'))
            {
                return Err(invalid("device-info serial disagrees with BLE name"));
            }
        }
        let identity = Identity {
            model,
            serial,
            version,
            layout,
        };
        self.identity = Some(identity.clone());
        Ok(identity)
    }

    /// Downloads newest first, excluding the stored fingerprint and older dives.
    /// Consumer `Break` stops without fetching another profile; call [`Self::close`]
    /// afterwards, including after a download error.
    ///
    /// # Errors
    /// Invalid pointers, malformed records, wrong fingerprint size, checksum or transport errors.
    pub async fn download(
        &mut self,
        identity: &Identity,
        fingerprint: Option<&[u8]>,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        self.download_with_cancel(identity, fingerprint, || false, on_dive)
            .await
            .map(|_| ())
    }

    /// Downloads with cancellation checks before each memory block and each callback.
    /// Cancellation returns [`DownloadOutcome::Cancelled`] and leaves the link usable
    /// for an explicit close. Transport reads themselves use a one-second timeout.
    ///
    /// # Errors
    /// The same errors as [`Self::download`].
    pub async fn download_with_cancel(
        &mut self,
        identity: &Identity,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        self.download_logbook_with_cancel(
            identity,
            Logbook::Primary,
            fingerprint,
            cancelled,
            on_dive,
        )
        .await
    }

    /// Downloads a selected independent logbook, preserving its original entry as fingerprint.
    /// i450T freedive records require [`parse_i450t_freedive`]. Normal [`parse`] handles
    /// the primary format. Consumers retain the selected logbook with every backup.
    ///
    /// # Errors
    /// Unsupported model/logbook combination or the errors described by [`Self::download`].
    pub async fn download_logbook(
        &mut self,
        identity: &Identity,
        logbook: Logbook,
        fingerprint: Option<&[u8]>,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        self.download_logbook_with_cancel(identity, logbook, fingerprint, || false, on_dive)
            .await
            .map(|_| ())
    }

    /// Downloads a selected logbook with cancellation between reads and callbacks.
    /// Fingerprints from other logbooks are rejected by their distinct entry lengths.
    ///
    /// # Errors
    /// Unsupported model/logbook combination, invalid identity/pointers or transport errors.
    pub async fn download_logbook_with_cancel(
        &mut self,
        identity: &Identity,
        logbook: Logbook,
        fingerprint: Option<&[u8]>,
        mut cancelled: impl FnMut() -> bool,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let Some(current) = &self.identity else {
            return Err(invalid("identify before download"));
        };
        if current.model != identity.model
            || current.serial != identity.serial
            || current.version != identity.version
        {
            return Err(invalid("identity belongs to another session"));
        }
        let (layout, pointer_page) = logbook.layout(identity)?;
        if fingerprint.is_some_and(|value| value.len() != layout.entry_size) {
            return Err(invalid("fingerprint entry size"));
        }
        self.cache = None;
        if cancelled() {
            return Ok(DownloadOutcome::Cancelled);
        }
        if layout.log_begin == layout.log_end {
            return Ok(DownloadOutcome::Complete);
        }
        let Some(entries) = self
            .read_logbook(layout, pointer_page, fingerprint, &mut cancelled)
            .await?
        else {
            return Ok(DownloadOutcome::Cancelled);
        };
        let mut remaining = layout.profile_end.saturating_sub(layout.profile_begin);
        let mut previous = None;
        let mut data_error = false;
        for entry in entries {
            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            let Ok((first, last)) = profile_pointers(layout, &entry) else {
                data_error = true;
                continue;
            };
            let length =
                ring_distance(layout.profile_begin, layout.profile_end, first, last, true)?;
            let gap = ring_distance(
                layout.profile_begin,
                layout.profile_end,
                last,
                previous.unwrap_or(last),
                false,
            )?;
            let occupied = length
                .checked_add(gap)
                .ok_or_else(|| invalid("profile span overflow"))?;
            if occupied > remaining {
                break;
            }
            remaining = remaining.saturating_sub(occupied);
            previous = Some(first);
            let data_len = if layout.high_base == 0 {
                length
            } else {
                let packed = u32::from(word(&entry, 12)?);
                let pages = ((packed & 0xE000) >> 1) | (packed & 0x0FFF);
                let size = pages
                    .checked_add(1)
                    .and_then(|pages| pages.checked_mul(16))
                    .ok_or_else(|| invalid("high-memory record length overflow"))?;
                if size > length {
                    return Err(invalid(
                        "high-memory record length exceeds profile allocation",
                    ));
                }
                size
            };
            // Read just the occupied dive bytes. Ring gaps and 256-byte padding do not
            // belong to a dive; the overwrite accounting above still includes them.
            let Some(profile) = self
                .read_profile(layout, first, data_len, &mut cancelled)
                .await?
            else {
                return Ok(DownloadOutcome::Cancelled);
            };
            let mut data = entry.clone();
            data.extend_from_slice(&profile);
            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            if on_dive(RawDive::new(entry, data)).is_break() {
                return Ok(DownloadOutcome::Stopped);
            }
        }
        if data_error {
            return Err(invalid("one or more logbook profile pointers were invalid"));
        }
        Ok(DownloadOutcome::Complete)
    }

    async fn read_logbook(
        &mut self,
        layout: Layout,
        pointer_page: u32,
        fingerprint: Option<&[u8]>,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Vec<Vec<u8>>>> {
        let pointers = self.read_range(layout, pointer_page, 16).await?;
        let oldest = u32::from(word(&pointers, 4)?);
        let newest = u32::from(word(&pointers, 6)?);
        let entry_size = u32::try_from(layout.entry_size).map_err(|_| invalid("entry size"))?;
        let valid_entry = |address| {
            (layout.log_begin..layout.log_end).contains(&address)
                && address.checked_rem(entry_size) == Some(0)
        };
        let end = if layout.exclusive_log_end {
            if newest == layout.log_end {
                layout.log_begin
            } else if valid_entry(newest) {
                newest
            } else {
                return Err(invalid("logbook end pointer"));
            }
        } else {
            if !valid_entry(newest) {
                return Err(invalid("newest logbook pointer"));
            }
            let next = newest
                .checked_add(entry_size)
                .ok_or_else(|| invalid("logbook end overflow"))?;
            if next == layout.log_end {
                layout.log_begin
            } else {
                next
            }
        };
        let oldest = if valid_entry(oldest) { oldest } else { end };
        let span = ring_distance(layout.log_begin, layout.log_end, oldest, end, true)?;
        let mut cursor = end;
        let mut entries = Vec::new();
        for _ in 0..span
            .checked_div(entry_size)
            .ok_or_else(|| invalid("zero logbook entry size"))?
        {
            if cancelled() {
                return Ok(None);
            }
            cursor = if cursor == layout.log_begin {
                layout.log_end
            } else {
                cursor
            };
            cursor = cursor
                .checked_sub(entry_size)
                .ok_or_else(|| invalid("logbook cursor"))?;
            let entry = self.read_range(layout, cursor, layout.entry_size).await?;
            if entry.iter().all(|&b| b == 0xFF) {
                continue;
            }
            if fingerprint == Some(entry.as_slice()) {
                break;
            }
            entries.push(entry);
        }
        Ok(Some(entries))
    }

    /// Sends the documented quit command and returns the underlying link.
    ///
    /// # Errors
    /// Rejection, malformed quit reply, timeout or transport failure.
    pub async fn close(mut self) -> Result<L> {
        self.command(&[0x6A, 0x05, 0xA5, 0x00], 0, 0, NAK).await?;
        Ok(self.link)
    }

    async fn handshake(&mut self) -> Result<()> {
        let Some(name) = &self.advertised else {
            return Ok(());
        };
        let mut command = Vec::from([ACCESS]);
        command.extend_from_slice(&name.serial);
        command.extend_from_slice(&[0, 0]);
        let checksum = Sum8::of(
            command
                .get(1..)
                .ok_or_else(|| invalid("handshake payload"))?,
        )
        .value();
        command.push(checksum);
        match self.command(&command, 0, 0, ACK).await {
            Err(Error::Rejected {
                command: ACCESS,
                code: NAK,
            }) => Ok(()),
            result => result.map(|_| ()),
        }
    }

    async fn command(
        &mut self,
        command: &[u8],
        count: usize,
        checksum_size: usize,
        status: u8,
    ) -> Result<Vec<u8>> {
        let expected = count
            .checked_add(checksum_size)
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| invalid("reply length overflow"))?;
        for attempt in 0..3 {
            let result = match self.link.exchange(command, expected).await {
                Ok(reply) => checked_reply(
                    &reply,
                    command
                        .first()
                        .copied()
                        .ok_or_else(|| invalid("empty command"))?,
                    count,
                    checksum_size,
                    status,
                ),
                Err(error) => Err(error),
            };
            match result {
                Err(Error::Timeout | Error::Protocol(_)) if attempt < 2 => {
                    self.clock.sleep(Duration::from_millis(100)).await;
                    self.link.purge().await?;
                }
                other => return other,
            }
        }
        Err(invalid("retry limit"))
    }

    async fn read_range(&mut self, layout: Layout, address: u32, size: usize) -> Result<Vec<u8>> {
        let size_u32 = u32::try_from(size).map_err(|_| invalid("read length"))?;
        let end = address
            .checked_add(size_u32)
            .filter(|&end| end <= layout.memory_end)
            .ok_or_else(|| invalid("read outside device memory"))?;
        let mut output = Vec::with_capacity(size);
        let mut position = address;
        while position < end {
            let block_size = if self.link.carriage() == Carriage::VtxBle {
                16
            } else if layout.high_base != 0 && position >= layout.high_base {
                256
            } else {
                layout.block
            };
            let unit = u32::try_from(block_size).map_err(|_| invalid("block size"))?;
            let aligned = position.saturating_sub(
                position
                    .checked_rem(unit)
                    .ok_or_else(|| invalid("zero memory block size"))?,
            );
            if self
                .cache
                .as_ref()
                .is_none_or(|(address, _)| *address != aligned)
            {
                // Pro Plus 4 needs access refreshed before every fiftieth block.
                if self.advertised.is_some()
                    && self
                        .selected_model
                        .is_some_and(|model| model.code() == 0x4656)
                    && self.reads % 50 == 49
                {
                    self.command(&[VERSION], 16, 1, ACK).await?;
                    self.handshake().await?;
                }
                let (command, page, checksum) =
                    if layout.high_base != 0 && aligned >= layout.high_base {
                        (READ_HIGH, aligned.saturating_sub(layout.high_base) / 256, 2)
                    } else {
                        (
                            match block_size {
                                16 => READ_SMALL,
                                128 => 0xB4,
                                256 => READ_LARGE,
                                _ => return Err(invalid("read block geometry")),
                            },
                            aligned / 16,
                            if block_size == 256
                                || self
                                    .selected_model
                                    .is_some_and(|model| model.code() == 0x4656)
                            {
                                2
                            } else {
                                1
                            },
                        )
                    };
                let [hi, lo] = u16::try_from(page)
                    .map_err(|_| invalid("read page overflow"))?
                    .to_be_bytes();
                let data = self
                    .command(&[command, hi, lo], block_size, checksum, ACK)
                    .await?;
                self.cache = Some((aligned, data));
                self.reads = self.reads.saturating_add(1);
            }
            let (_, data) = self
                .cache
                .as_ref()
                .ok_or_else(|| invalid("missing read cache"))?;
            let offset = usize::try_from(position.saturating_sub(aligned))
                .map_err(|_| invalid("block offset"))?;
            let count = usize::try_from(end.saturating_sub(position))
                .map_err(|_| invalid("remaining read length"))?
                .min(block_size.saturating_sub(offset));
            if count == 0 {
                return Err(invalid("empty memory read"));
            }
            output.extend_from_slice(
                data.get(offset..offset.saturating_add(count))
                    .ok_or_else(|| invalid("short memory block"))?,
            );
            position = position
                .checked_add(u32::try_from(count).map_err(|_| invalid("read count"))?)
                .ok_or_else(|| invalid("read cursor"))?;
        }
        Ok(output)
    }

    async fn read_profile(
        &mut self,
        layout: Layout,
        first: u32,
        size: u32,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Vec<u8>>> {
        let mut result = Vec::new();
        let mut cursor = first;
        let mut left = size;
        while left != 0 {
            if cancelled() {
                return Ok(None);
            }
            let block = if layout.high_base != 0 {
                256
            } else {
                u32::try_from(layout.block).map_err(|_| invalid("profile block"))?
            };
            let count = left.min(layout.profile_end.saturating_sub(cursor)).min(
                block.saturating_sub(
                    cursor
                        .checked_rem(block)
                        .ok_or_else(|| invalid("zero profile block size"))?,
                ),
            );
            if count == 0 {
                return Err(invalid("profile cursor outside ring"));
            }
            result.extend(
                self.read_range(
                    layout,
                    cursor,
                    usize::try_from(count).map_err(|_| invalid("profile read count"))?,
                )
                .await?,
            );
            left = left.saturating_sub(count);
            cursor = cursor
                .checked_add(count)
                .ok_or_else(|| invalid("profile cursor overflow"))?;
            if cursor == layout.profile_end {
                cursor = layout.profile_begin;
            }
        }
        Ok(Some(result))
    }
}

fn advertised(name: &str) -> Result<Advertised> {
    let [a, b, rest @ ..] = name.as_bytes() else {
        return Err(invalid("BLE name prefix"));
    };
    if !a.is_ascii_alphabetic()
        || !b.is_ascii_alphabetic()
        || rest.len() != 6
        || !rest.iter().all(u8::is_ascii_digit)
    {
        return Err(invalid(
            "BLE name must contain two letters and six decimal digits",
        ));
    }
    let model = Model::from_code(u16::from_be_bytes([
        a.to_ascii_uppercase(),
        b.to_ascii_uppercase(),
    ]))?;
    let mut serial = [0; 6];
    for (slot, &byte) in serial.iter_mut().zip(rest) {
        *slot = byte.saturating_sub(b'0');
    }
    Ok(Advertised { model, serial })
}

fn checked_reply(
    reply: &[u8],
    command: u8,
    count: usize,
    checksum: usize,
    expected_status: u8,
) -> Result<Vec<u8>> {
    let (&status, rest) = reply
        .split_first()
        .ok_or_else(|| invalid("missing reply status"))?;
    if status != expected_status {
        if status == NAK {
            return Err(Error::Rejected {
                command,
                code: status,
            });
        }
        return Err(invalid("unexpected reply status"));
    }
    if count == 0 {
        if !rest.is_empty() {
            return Err(invalid("unexpected bytes after bare acknowledgement"));
        }
        return Ok(Vec::new());
    }
    let actual = rest
        .len()
        .checked_sub(checksum)
        .filter(|&len| len >= count && len <= 256)
        .ok_or_else(|| invalid("reply data length"))?;
    let data = rest
        .get(..actual)
        .ok_or_else(|| invalid("reply data bounds"))?;
    let trailer = rest
        .get(actual..)
        .ok_or_else(|| invalid("reply checksum bounds"))?;
    let valid = match checksum {
        1 => trailer == [Sum8::of(data).value()],
        2 => trailer == Sum16::of(data).value().to_le_bytes(),
        _ => false,
    };
    if !valid {
        return Err(invalid("reply checksum mismatch"));
    }
    Ok(data
        .get(..count)
        .ok_or_else(|| invalid("reply truncation bounds"))?
        .to_vec())
}

fn profile_pointers(layout: Layout, entry: &[u8]) -> Result<(u32, u32)> {
    let (mut first, mut last) = match layout.pointers {
        0 => (word(entry, 5)?, word(entry, 6)? >> 4),
        1 => (word(entry, 4)?, word(entry, 6)?),
        2 | 3 => (word(entry, 16)?, word(entry, 18)?),
        _ => return Err(invalid("profile pointer encoding")),
    };
    let unit = if layout.high_base == 0 { 16 } else { 256 };
    let pages = layout
        .memory_end
        .saturating_sub(layout.high_base)
        .checked_div(unit)
        .ok_or_else(|| invalid("zero profile page size"))?;
    let mask = match pages {
        0..=4096 => 0x0FFF,
        4097..=8192 => 0x1FFF,
        8193..=16384 => 0x3FFF,
        _ => 0x7FFF,
    };
    let (mut first, mut last) = if layout.pointers == 3 {
        (u32::from(first), u32::from(last))
    } else {
        first &= mask;
        last &= mask;
        (
            u32::from(first)
                .checked_mul(unit)
                .ok_or_else(|| invalid("profile first pointer overflow"))?,
            u32::from(last)
                .checked_mul(unit)
                .ok_or_else(|| invalid("profile last pointer overflow"))?,
        )
    };
    first = first
        .checked_add(layout.high_base)
        .ok_or_else(|| invalid("profile first address overflow"))?;
    last = last
        .checked_add(unit)
        .and_then(|n| n.checked_add(layout.high_base))
        .ok_or_else(|| invalid("profile last address overflow"))?;
    if !(layout.profile_begin..layout.profile_end).contains(&first)
        || !(layout.profile_begin..=layout.profile_end).contains(&last)
    {
        return Err(invalid("profile pointer outside ring"));
    }
    if last == layout.profile_end {
        last = layout.profile_begin;
    }
    Ok((first, last))
}

fn ring_distance(begin: u32, end: u32, from: u32, to: u32, full: bool) -> Result<u32> {
    if begin >= end || !(begin..end).contains(&from) || !(begin..end).contains(&to) {
        return Err(invalid("ring pointer outside range"));
    }
    let distance = if to >= from {
        to.saturating_sub(from)
    } else {
        end.saturating_sub(from)
            .saturating_add(to.saturating_sub(begin))
    };
    Ok(if distance == 0 && full {
        end.saturating_sub(begin)
    } else {
        distance
    })
}
fn invalid(field: &str) -> Error {
    Error::Protocol(format!("Pelagic Atom2: {field}"))
}
fn byte(data: &[u8], offset: usize) -> Result<u8> {
    data.get(offset)
        .copied()
        .ok_or_else(|| invalid(&format!("missing byte at {offset:#x}")))
}
fn word(data: &[u8], offset: usize) -> Result<u16> {
    data.get(offset..)
        .and_then(<[u8]>::first_chunk::<2>)
        .map(|&v| u16::from_le_bytes(v))
        .ok_or_else(|| invalid(&format!("missing word at {offset:#x}")))
}
fn word_be(data: &[u8], offset: usize) -> Result<u16> {
    word(data, offset).map(u16::swap_bytes)
}
fn bcd(value: u8) -> Result<u8> {
    if value & 0x0F > 9 || value >> 4 > 9 {
        return Err(invalid(&format!("invalid BCD digit in byte {value:#04x}")));
    }
    Ok((value >> 4).saturating_mul(10).saturating_add(value & 0x0F))
}
