//! FAT short-name and validated UTF-16 long-name directory entries.
use super::{Kind, Record};
use crate::error::invalid;
use crate::{
    Error, Result,
    bytes::Reader,
    transport::storage::{EntryKind, is_component},
};
use alloc::{collections::BTreeSet, string::String, vec::Vec};
#[derive(Default)]
pub(super) struct Directory {
    pub(super) records: Vec<Record>,
    names: BTreeSet<String>,
    pub(super) long: Vec<Vec<u16>>,
    ordinal: u8,
    checksum: u8,
}
impl Directory {
    pub(super) fn push(&mut self, data: &[u8], limit: usize, fat_kind: Kind) -> Result<bool> {
        let r = Reader::new(data);
        match r.u8(0)? {
            0 => {
                if !self.long.is_empty() {
                    return Err(invalid("orphan long name"));
                }
                return Ok(true);
            }
            0xe5 => {
                self.long.clear();
                return Ok(false);
            }
            _ => {}
        }
        let attr = r.u8(11)?;
        if attr == 0x0f {
            self.fragment(data)?;
            return Ok(false);
        }
        if attr & 8 != 0 {
            self.long.clear();
            return Ok(false);
        }
        let raw = r.slice(0, 11)?;
        let name = if self.long.is_empty() {
            short_name(raw, r.u8(12)?)?
        } else {
            self.finish(raw)?
        };
        if name == "." || name == ".." {
            return Ok(false);
        }
        if !is_component(&name) || !self.names.insert(name.to_ascii_lowercase()) {
            return Err(invalid("unsafe or ambiguous name"));
        }
        if self.records.len() >= limit {
            return Err(invalid("entry limit"));
        }
        let kind = if attr & 0x10 == 0 {
            EntryKind::File
        } else {
            EntryKind::Directory
        };
        let high = if fat_kind == Kind::Fat32 {
            u32::from(r.u16_le(20)? & 0x0fff) << 16
        } else {
            0
        };
        let cluster = u32::from(r.u16_le(26)?) | high;
        self.records.push(Record {
            name,
            kind,
            cluster,
            size: r.u32_le(28)?,
        });
        Ok(false)
    }
    fn fragment(&mut self, data: &[u8]) -> Result<()> {
        let r = Reader::new(data);
        let ordinal = r.u8(0)?;
        let index = ordinal & 0x1f;
        if index == 0 || index > 20 || ordinal & 0xa0 != 0 || r.u8(12)? != 0 || r.u16_le(26)? != 0 {
            return Err(invalid("long name entry"));
        }
        if ordinal & 0x40 != 0 {
            if !self.long.is_empty() {
                return Err(invalid("overlapping long names"));
            }
            self.long = alloc::vec![Vec::new();usize::from(index)];
            self.ordinal = index;
            self.checksum = r.u8(13)?;
        }
        if self.long.is_empty() || index != self.ordinal || r.u8(13)? != self.checksum {
            return Err(invalid("long name sequence"));
        }
        let mut units = Vec::with_capacity(13);
        for offset in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30] {
            units.push(r.u16_le(offset)?);
        }
        *self
            .long
            .get_mut(usize::from(index.saturating_sub(1)))
            .ok_or_else(|| invalid("long name index"))? = units;
        self.ordinal = self
            .ordinal
            .checked_sub(1)
            .ok_or_else(|| invalid("long name ordinal"))?;
        Ok(())
    }
    fn finish(&mut self, short: &[u8]) -> Result<String> {
        let sum = short
            .iter()
            .fold(0u8, |sum, byte| sum.rotate_right(1).wrapping_add(*byte));
        if self.ordinal != 0 || sum != self.checksum {
            return Err(invalid("long name checksum"));
        }
        let units: Vec<_> = core::mem::take(&mut self.long)
            .into_iter()
            .flatten()
            .collect();
        let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
        if end == 0
            || end > 255
            || units.get(..end).is_none_or(|u| u.contains(&0xffff))
            || units
                .get(end..)
                .is_none_or(|tail| tail.iter().skip(1).any(|u| *u != 0xffff))
        {
            return Err(invalid("long name padding"));
        }
        String::from_utf16(units.get(..end).ok_or_else(|| invalid("long name"))?)
            .map_err(|_| invalid("long name UTF-16"))
    }
}
fn short_name(data: &[u8], flags: u8) -> Result<String> {
    if data.first() == Some(&0x05) || !data.is_ascii() {
        return Err(Error::Unsupported("FAT OEM short-name code page"));
    }
    let name = core::str::from_utf8(data.get(..8).ok_or_else(|| invalid("short name"))?)
        .map_err(|_| invalid("short name"))?
        .trim_end_matches(' ');
    let extension =
        core::str::from_utf8(data.get(8..11).ok_or_else(|| invalid("short extension"))?)
            .map_err(|_| invalid("short extension"))?
            .trim_end_matches(' ');
    let mut name = if flags & 8 != 0 {
        name.to_ascii_lowercase()
    } else {
        String::from(name)
    };
    if !extension.is_empty() {
        name.push('.');
        if flags & 16 != 0 {
            name.push_str(&extension.to_ascii_lowercase());
        } else {
            name.push_str(extension);
        }
    }
    Ok(name)
}
