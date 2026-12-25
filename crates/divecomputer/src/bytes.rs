//! Checked access to integer fields in device records.

use crate::{Error, Result};
use alloc::format;

/// A borrowed record with checked offsets and explicit integer byte order.
#[derive(Clone, Copy, Debug)]
pub struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    /// Borrows a record without reading or allocating.
    #[must_use]
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    /// Borrows `length` bytes at `offset`.
    ///
    /// # Errors
    /// Returns a protocol error naming the offset for overflow or truncated data.
    pub fn slice(self, offset: usize, length: usize) -> Result<&'a [u8]> {
        let end = offset
            .checked_add(length)
            .ok_or_else(|| Error::Protocol(format!("field at {offset}: length overflow")))?;
        self.data
            .get(offset..end)
            .ok_or_else(|| Error::Protocol(format!("field at {offset}: need {length} bytes")))
    }

    /// Copies a fixed-width field.
    ///
    /// # Errors
    /// Returns a protocol error for an out-of-bounds or overflowing range.
    pub fn field<const N: usize>(self, offset: usize) -> Result<[u8; N]> {
        self.slice(offset, N)?
            .try_into()
            .map_err(|_| Error::Protocol(format!("field width at {offset}")))
    }

    /// Reads one byte.
    ///
    /// # Errors
    /// Returns a protocol error if `offset` is outside the record.
    pub fn u8(self, offset: usize) -> Result<u8> {
        let [value] = self.field(offset)?;
        Ok(value)
    }

    /// Reads a little-endian 16-bit integer.
    ///
    /// # Errors
    /// Returns a protocol error for a truncated or overflowing field.
    pub fn u16_le(self, offset: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(self.field(offset)?))
    }

    /// Reads a big-endian 16-bit integer.
    ///
    /// # Errors
    /// Returns a protocol error for a truncated or overflowing field.
    pub fn u16_be(self, offset: usize) -> Result<u16> {
        Ok(u16::from_be_bytes(self.field(offset)?))
    }

    /// Reads a little-endian 32-bit integer.
    ///
    /// # Errors
    /// Returns a protocol error for a truncated or overflowing field.
    pub fn u32_le(self, offset: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.field(offset)?))
    }

    /// Reads a big-endian 32-bit integer.
    ///
    /// # Errors
    /// Returns a protocol error for a truncated or overflowing field.
    pub fn u32_be(self, offset: usize) -> Result<u32> {
        Ok(u32::from_be_bytes(self.field(offset)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_wire_byte_orders_and_checks_boundaries() -> Result<()> {
        let reader = Reader::new(&[0x12, 0x34, 0x56, 0x78]);
        assert_eq!(reader.u8(3)?, 0x78);
        assert_eq!(reader.u16_le(1)?, 0x5634);
        assert_eq!(reader.u16_be(1)?, 0x3456);
        assert_eq!(reader.u32_le(0)?, 0x7856_3412);
        assert_eq!(reader.u32_be(0)?, 0x1234_5678);
        assert_eq!(reader.slice(4, 0)?, [0u8; 0]);
        assert!(reader.u16_le(3).is_err());
        assert!(reader.u8(4).is_err());
        assert!(reader.slice(usize::MAX, 2).is_err());
        Ok(())
    }
}
