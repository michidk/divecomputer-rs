//! Shared, checked serial page operations for the two legacy Pelagic cables.
use alloc::{format, vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    checksum::{NibbleSum, Sum8},
    dive::{Deco, RawDive},
    transport::{ByteStream, Clock},
    units::Depth,
};

pub(crate) fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Pelagic: {message}"))
}
pub(crate) fn byte(data: &[u8], at: usize) -> Result<u8> {
    divecomputer_core::bytes::Reader::new(data).u8(at)
}
pub(crate) fn word(data: &[u8], at: usize) -> Result<u16> {
    divecomputer_core::bytes::Reader::new(data).u16_le(at)
}
#[cfg(feature = "pelagic-i330r")]
pub(crate) fn dword(data: &[u8], at: usize) -> Result<u32> {
    divecomputer_core::bytes::Reader::new(data).u32_le(at)
}
#[cfg(feature = "pelagic-vtpro")]
pub(crate) fn bcd(value: u8) -> Result<u8> {
    if value & 15 > 9 || value >> 4 > 9 {
        return Err(invalid("invalid BCD"));
    }
    Ok((value >> 4).saturating_mul(10).saturating_add(value & 15))
}
pub(crate) fn date(
    year: i16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
) -> Result<jiff::civil::DateTime> {
    jiff::civil::DateTime::new(
        year,
        i8::try_from(month).map_err(|_| invalid("month"))?,
        i8::try_from(day).map_err(|_| invalid("day"))?,
        i8::try_from(hour).map_err(|_| invalid("hour"))?,
        i8::try_from(minute).map_err(|_| invalid("minute"))?,
        0,
        0,
    )
    .map_err(|_| invalid("calendar date"))
}
pub(crate) fn deco(stop: u8, minutes: u16) -> Deco {
    let time = Duration::from_secs(u64::from(minutes).saturating_mul(60));
    if stop == 0 {
        Deco::Ndl { time }
    } else {
        Deco::Stop {
            depth: Depth::from_feet(f64::from(stop)),
            time: Some(time),
        }
    }
}
pub(crate) fn distance(begin: u32, end: u32, first: u32, last: u32, full: bool) -> Result<u32> {
    let ring = divecomputer_core::ring::Ring::new(begin, end)?;
    let last = if last == end { begin } else { last };
    let value = ring.distance(first, last)?;
    Ok(if value == 0 && full {
        ring.len()
    } else {
        value
    })
}

/// Completion status shared by legacy Pelagic downloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum DownloadOutcome {
    /// Download reached the oldest dive, fingerprint, or overwritten profile.
    Complete,
    /// Caller requested cancellation between operations.
    Cancelled,
    /// Consumer stopped delivery.
    Stopped,
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum Cable {
    Veo,
    #[cfg_attr(not(feature = "pelagic-vtpro"), allow(dead_code))]
    Vt,
    #[cfg_attr(not(feature = "pelagic-vtpro"), allow(dead_code))]
    Ai500,
}
#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub log_begin: u32,
    pub log_end: u32,
    pub profile_begin: u32,
    pub memory_end: u32,
    pub exclusive: bool,
    pub packed: bool,
}
pub(crate) const VEO: Layout = Layout {
    log_begin: 0x400,
    log_end: 0x600,
    profile_begin: 0x600,
    memory_end: 0x8000,
    exclusive: true,
    packed: false,
};
#[cfg(feature = "pelagic-vtpro")]
pub(crate) const VT: Layout = Layout {
    log_begin: 0x240,
    log_end: 0x440,
    profile_begin: 0x440,
    memory_end: 0x8000,
    exclusive: false,
    packed: true,
};
#[cfg(feature = "pelagic-vtpro")]
pub(crate) const WISDOM: Layout = Layout {
    log_begin: 0x3d0,
    log_end: 0x5d0,
    profile_begin: 0x5d0,
    ..VT
};
#[cfg(feature = "pelagic-vtpro")]
pub(crate) const AI500: Layout = Layout {
    log_begin: 0,
    log_end: 0,
    profile_begin: 0x200,
    memory_end: 0x0002_0000,
    exclusive: false,
    packed: false,
};

/// Validates legacy ACK + checksummed blocks, optionally followed by a trailer.
///
/// # Errors
/// Incorrect byte count, ACK, block checksum or trailer.
pub fn decode_blocks(
    reply: &[u8],
    block_size: usize,
    count: usize,
    nibble: bool,
    trailer: Option<u8>,
) -> Result<Vec<u8>> {
    if block_size == 0 || count > 256 {
        return Err(invalid("reply geometry"));
    }
    let encoded = block_size
        .checked_add(1)
        .and_then(|n| n.checked_mul(count))
        .ok_or_else(|| invalid("reply size overflow"))?;
    let expected = encoded
        .checked_add(1)
        .and_then(|n| n.checked_add(usize::from(trailer.is_some())))
        .ok_or_else(|| invalid("reply size overflow"))?;
    if reply.len() != expected
        || reply.first() != Some(&0x5a)
        || trailer.is_some_and(|value| reply.last() != Some(&value))
    {
        return Err(invalid("reply length, ACK or trailer"));
    }
    let mut output = Vec::new();
    for block in reply
        .get(1..encoded.saturating_add(1))
        .ok_or_else(|| invalid("reply payload"))?
        .chunks_exact(block_size.saturating_add(1))
    {
        let data = block
            .get(..block_size)
            .ok_or_else(|| invalid("reply block"))?;
        let checksum = if nibble {
            NibbleSum::of(data).value()
        } else {
            Sum8::of(data).value()
        };
        if block.last() != Some(&checksum) {
            return Err(invalid("block checksum"));
        }
        output.extend_from_slice(data);
    }
    Ok(output)
}

pub(crate) struct Serial<S, C> {
    pub stream: S,
    pub clock: C,
    pub cable: Cable,
    pub layout: Layout,
}
impl<S: ByteStream, C: Clock> Serial<S, C> {
    pub(crate) async fn exact(&mut self, size: usize, timeout: Duration) -> Result<Vec<u8>> {
        if size > 2305 {
            return Err(invalid("serial reply exceeds limit"));
        }
        let mut output = vec![0; size];
        divecomputer_core::transport::read_exact(&mut self.stream, &mut output, timeout).await?;
        Ok(output)
    }
    pub(crate) async fn raw(
        &mut self,
        command: &[u8],
        size: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        self.stream.purge().await?;
        self.stream.write(command).await?;
        self.exact(size, timeout).await
    }
    pub(crate) async fn blocks(
        &mut self,
        command: &[u8],
        width: usize,
        count: usize,
        nibble: bool,
        trailer: Option<u8>,
    ) -> Result<Vec<u8>> {
        let size = width
            .checked_add(1)
            .and_then(|n| n.checked_mul(count))
            .and_then(|n| n.checked_add(1usize.saturating_add(usize::from(trailer.is_some()))))
            .ok_or_else(|| invalid("block response size"))?;
        for attempt in 0..3 {
            let result = self
                .raw(command, size, Duration::from_secs(3))
                .await
                .and_then(|reply| decode_blocks(&reply, width, count, nibble, trailer));
            match result {
                Err(Error::Timeout | Error::Protocol(_)) if attempt < 2 => {
                    self.clock.sleep(Duration::from_millis(100)).await;
                }
                other => return other,
            }
        }
        Err(invalid("retry exhausted"))
    }
    pub(crate) async fn pages(&mut self, first: u16, last: u16) -> Result<Vec<u8>> {
        let count = last
            .checked_sub(first)
            .and_then(|n| n.checked_add(1))
            .filter(|&n| n <= 4)
            .ok_or_else(|| invalid("read pages span"))?;
        if u32::from(last).saturating_mul(16) >= self.layout.memory_end {
            return Err(invalid("read beyond memory"));
        }
        let (code, a, b, trailer) = match self.cable {
            Cable::Veo => (0x20, first.to_le_bytes(), last.to_le_bytes(), Some(0xa5)),
            _ => (0x34, first.to_be_bytes(), last.to_be_bytes(), None),
        };
        let mut command = vec![code];
        command.extend_from_slice(&a);
        command.extend_from_slice(&b);
        command.push(0);
        self.blocks(&command, 16, usize::from(count), false, trailer)
            .await
    }
    pub(crate) async fn range(&mut self, address: u32, size: usize) -> Result<Vec<u8>> {
        let end = address
            .checked_add(u32::try_from(size).map_err(|_| invalid("read length"))?)
            .filter(|&n| n <= self.layout.memory_end)
            .ok_or_else(|| invalid("read bounds"))?;
        let mut cursor = address;
        let mut output = Vec::new();
        while cursor < end {
            let page = cursor / 16;
            let pages = end
                .saturating_sub(page.saturating_mul(16))
                .saturating_add(15)
                / 16;
            let last = page.saturating_add(pages.min(4)).saturating_sub(1);
            let data = self
                .pages(
                    u16::try_from(page).map_err(|_| invalid("page"))?,
                    u16::try_from(last).map_err(|_| invalid("page"))?,
                )
                .await?;
            let offset = usize::try_from(cursor % 16).map_err(|_| invalid("page offset"))?;
            let count = usize::try_from(end.saturating_sub(cursor))
                .map_err(|_| invalid("range count"))?
                .min(data.len().saturating_sub(offset));
            if count == 0 {
                return Err(invalid("empty page"));
            }
            output.extend_from_slice(
                data.get(offset..offset.saturating_add(count))
                    .ok_or_else(|| invalid("page range"))?,
            );
            cursor = cursor
                .checked_add(u32::try_from(count).map_err(|_| invalid("count"))?)
                .ok_or_else(|| invalid("range cursor"))?;
        }
        Ok(output)
    }
    pub(crate) async fn entries(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Vec<Vec<u8>>>> {
        if fingerprint.is_some_and(|fp| fp.len() != 8) {
            return Err(invalid("fingerprint must contain 8 bytes"));
        }
        let mut entries = Vec::new();
        if matches!(self.cable, Cable::Ai500) {
            let pointers = self.range(0x110, 16).await?;
            let first = byte(&pointers, 2)?;
            let last = byte(&pointers, 3)?;
            if last < first {
                return Err(invalid("500 AI entry index span"));
            }
            for index in first..=last {
                if cancelled() {
                    return Ok(None);
                }
                let data = self
                    .blocks(&[0x52, index, index, 0], 8, 1, true, None)
                    .await?;
                if data.iter().all(|&b| b == 0xff) {
                    continue;
                }
                if fingerprint == Some(data.as_slice()) {
                    entries.clear();
                } else {
                    entries.push(data);
                }
            }
            entries.reverse();
            return Ok(Some(entries));
        }
        let pointers = self.range(0x40, 16).await?;
        let layout = self.layout;
        let oldest = u32::from(word(&pointers, 4)?);
        let newest = u32::from(word(&pointers, 6)?);
        let valid = |v| (layout.log_begin..layout.log_end).contains(&v) && v % 8 == 0;
        let end = if layout.exclusive && newest == layout.log_end {
            layout.log_begin
        } else if valid(newest) {
            if layout.exclusive {
                newest
            } else if newest.saturating_add(8) == layout.log_end {
                layout.log_begin
            } else {
                newest.saturating_add(8)
            }
        } else {
            return Err(invalid("logbook newest pointer"));
        };
        let first = if valid(oldest) { oldest } else { end };
        let size = distance(layout.log_begin, layout.log_end, first, end, true)?;
        let mut cursor = end;
        for _ in 0..size / 8 {
            if cancelled() {
                return Ok(None);
            }
            cursor = if cursor == layout.log_begin {
                layout.log_end
            } else {
                cursor
            }
            .checked_sub(8)
            .ok_or_else(|| invalid("entry cursor"))?;
            let entry = self.range(cursor, 8).await?;
            if entry.iter().all(|&b| b == 0xff) {
                continue;
            }
            if fingerprint == Some(entry.as_slice()) {
                break;
            }
            entries.push(entry);
        }
        Ok(Some(entries))
    }
    pub(crate) async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut cancelled: impl FnMut() -> bool,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        if cancelled() {
            return Ok(DownloadOutcome::Cancelled);
        }
        let Some(entries) = self.entries(fingerprint, &mut cancelled).await? else {
            return Ok(DownloadOutcome::Cancelled);
        };
        let layout = self.layout;
        let mut remaining = layout.memory_end.saturating_sub(layout.profile_begin);
        let mut previous = None;
        for entry in entries {
            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            let mask = if layout.memory_end <= 0x0001_0000 {
                0x0fff
            } else {
                0x1fff
            };
            let first = if layout.packed {
                word(&entry, 5)? & mask
            } else {
                word(&entry, 4)? & mask
            };
            let last = if layout.packed {
                (word(&entry, 6)? >> 4) & mask
            } else {
                word(&entry, 6)? & mask
            };
            let first = u32::from(first).saturating_mul(16);
            let last = u32::from(last).saturating_add(1).saturating_mul(16);
            let size = distance(layout.profile_begin, layout.memory_end, first, last, true)?;
            let last = if last == layout.memory_end {
                layout.profile_begin
            } else {
                last
            };
            let gap = distance(
                layout.profile_begin,
                layout.memory_end,
                last,
                previous.unwrap_or(last),
                false,
            )?;
            let occupied = size
                .checked_add(gap)
                .ok_or_else(|| invalid("profile size overflow"))?;
            if occupied > remaining {
                break;
            }
            remaining = remaining.saturating_sub(occupied);
            previous = Some(first);
            let mut data = entry.clone();
            let mut cursor = first;
            let mut left = size;
            while left != 0 {
                if cancelled() {
                    return Ok(DownloadOutcome::Cancelled);
                }
                let count = left.min(layout.memory_end.saturating_sub(cursor)).min(64);
                if count == 0 {
                    return Err(invalid("profile cursor"));
                }
                data.extend_from_slice(
                    &self
                        .range(
                            cursor,
                            usize::try_from(count).map_err(|_| invalid("profile read size"))?,
                        )
                        .await?,
                );
                left = left.saturating_sub(count);
                cursor = cursor.saturating_add(count);
                if cursor == layout.memory_end {
                    cursor = layout.profile_begin;
                }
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
}

pub(crate) async fn configure_serial(
    stream: &mut impl divecomputer_core::transport::SerialControl,
    clock: &impl Clock,
    settle: Duration,
) -> Result<()> {
    stream
        .configure(divecomputer_core::transport::SerialSettings::new(9600)?)
        .await?;
    stream.set_dtr(true).await?;
    stream.set_rts(false).await?;
    clock.sleep(Duration::from_millis(100)).await;
    stream.set_rts(true).await?;
    clock.sleep(settle).await;
    Ok(())
}
