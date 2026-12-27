//! Standard PTP/MTP object metadata for read-only file traversal.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/transports/usb-storage-mtp.html#5-mtp).
use super::{EntryKind, is_component};
use crate::{Error, Result, bytes::Reader};
use alloc::{string::String, vec::Vec};
fn malformed() -> Error {
    crate::error::invalid("MTP object metadata")
}

/// Standard `ObjectInfo` metadata, excluding image fields and dates.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ObjectInfo {
    /// Storage identifier.
    pub storage: u32,
    /// Parent object handle; zero at the storage root.
    pub parent: u32,
    /// Safe single-component filename.
    pub name: String,
    /// File size in bytes from the standard 32-bit dataset.
    pub size: u32,
    /// Ordinary file or generic folder association.
    pub kind: EntryKind,
}
impl ObjectInfo {
    /// Decodes a standard `ObjectInfo` dataset with four terminated PTP strings.
    ///
    /// # Errors
    /// Rejects truncation, invalid UTF-16, unsafe names, trailing bytes, unknown
    /// association types and the extended-size sentinel.
    pub fn decode(data: &[u8]) -> Result<Self> {
        let r = Reader::new(data);
        r.slice(0, 52)?;
        let mut offset = 52;
        let name = string(data, &mut offset)?;
        for _ in 0..3 {
            string(data, &mut offset)?;
        }
        if offset != data.len() || !is_component(&name) {
            return Err(malformed());
        }
        let size = r.u32_le(8)?;
        if size == u32::MAX {
            return Err(Error::Unsupported("MTP extended object size"));
        }
        let kind = if r.u16_le(4)? == 0x3001 {
            if r.u16_le(42)? != 1 {
                return Err(Error::Unsupported("MTP non-folder association"));
            }
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        Ok(Self {
            storage: r.u32_le(0)?,
            parent: r.u32_le(38)?,
            name,
            size,
            kind,
        })
    }
}
fn string(data: &[u8], offset: &mut usize) -> Result<String> {
    let r = Reader::new(data);
    let count = usize::from(r.u8(*offset)?);
    *offset = offset.checked_add(1).ok_or_else(malformed)?;
    if count == 0 {
        return Ok(String::new());
    }
    let bytes = r.slice(*offset, count.checked_mul(2).ok_or_else(malformed)?)?;
    *offset = offset.checked_add(bytes.len()).ok_or_else(malformed)?;
    let mut units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| {
            let mut pair = [0; 2];
            pair.copy_from_slice(p);
            u16::from_le_bytes(pair)
        })
        .collect();
    if units.pop() != Some(0) || units.contains(&0) {
        return Err(malformed());
    }
    String::from_utf16(&units).map_err(|_| malformed())
}
