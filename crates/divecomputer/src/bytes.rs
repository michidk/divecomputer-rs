//! Checked access to integer fields in device records.

use crate::{Result, error::invalid};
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
            .ok_or_else(|| invalid(format!("field at {offset}: length overflow")))?;
        self.data
            .get(offset..end)
            .ok_or_else(|| invalid(format!("field at {offset}: need {length} bytes")))
    }

    /// Copies a fixed-width field.
    ///
    /// # Errors
    /// Returns a protocol error for an out-of-bounds or overflowing range.
    pub fn field<const N: usize>(self, offset: usize) -> Result<[u8; N]> {
        self.slice(offset, N)?
            .try_into()
            .map_err(|_| invalid(format!("field width at {offset}")))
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

/// Sequential reads through a record, tracking the position for error messages.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(feature = "all-protocols"), allow(dead_code))]
pub(crate) struct Cursor<'a> {
    data: &'a [u8],
    position: usize,
}

#[cfg_attr(not(feature = "all-protocols"), allow(dead_code))]
impl<'a> Cursor<'a> {
    pub(crate) const fn new(data: &'a [u8]) -> Self {
        Self::starting_at(data, 0)
    }

    /// Starts reading at `position`; a position past the end leaves nothing to read.
    pub(crate) const fn starting_at(data: &'a [u8], position: usize) -> Self {
        Self { data, position }
    }

    /// Borrows the next `length` bytes and advances past them.
    pub(crate) fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let bytes = Reader::new(self.data).slice(self.position, length)?;
        self.position = self.position.saturating_add(length);
        Ok(bytes)
    }

    /// Copies the next fixed-width field.
    pub(crate) fn field<const N: usize>(&mut self) -> Result<[u8; N]> {
        let bytes = Reader::new(self.data).field(self.position)?;
        self.position = self.position.saturating_add(N);
        Ok(bytes)
    }

    pub(crate) fn u8(&mut self) -> Result<u8> {
        let [value] = self.field()?;
        Ok(value)
    }

    pub(crate) fn u16_le(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.field()?))
    }

    /// Bytes read so far.
    pub(crate) const fn position(&self) -> usize {
        self.position
    }

    /// Unread bytes.
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.data.get(self.position..).unwrap_or_default()
    }

    pub(crate) fn remaining(&self) -> usize {
        self.rest().len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rest().is_empty()
    }
}

/// Decodes one packed BCD byte (`0x42` is 42).
///
/// # Errors
/// Returns a protocol error if either nibble is above 9.
#[cfg_attr(not(feature = "all-protocols"), allow(dead_code))]
pub(crate) fn bcd(value: u8) -> Result<u8> {
    let (high, low) = (value >> 4, value & 0x0F);
    if high > 9 || low > 9 {
        return Err(invalid(format!("invalid BCD byte {value:#04x}")));
    }
    Ok(high.saturating_mul(10).saturating_add(low))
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

    #[test]
    fn cursor_advances_and_reports_rest() -> Result<()> {
        let mut cursor = Cursor::new(&[1, 0x34, 0x12, 0x56, 0x78, 9]);
        assert_eq!(cursor.u8()?, 1);
        assert_eq!(cursor.u16_le()?, 0x1234);
        assert_eq!(cursor.take(2)?, [0x56, 0x78]);
        assert_eq!((cursor.position(), cursor.rest()), (5, &[9][..]));
        assert!(cursor.u16_le().is_err());
        assert_eq!(cursor.take(1)?, [9]);
        assert!(cursor.is_empty());
        Ok(())
    }

    #[test]
    fn bcd_accepts_decimal_nibbles_only() {
        assert_eq!(bcd(0x42), Ok(42));
        assert_eq!(bcd(0x99), Ok(99));
        assert!(bcd(0x4A).is_err());
        assert!(bcd(0xA0).is_err());
    }
}
