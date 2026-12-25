//! Address arithmetic for nonempty circular device-memory regions.

use crate::{Error, Result};
use alloc::format;
use core::ops::Range;

/// A nonempty byte-addressed ring with an exclusive upper bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ring {
    begin: u32,
    end: u32,
}

impl Ring {
    /// Validates an address region. Equal bounds do not represent a full ring.
    ///
    /// # Errors
    /// Rejects empty and reversed regions.
    pub fn new(begin: u32, end: u32) -> Result<Self> {
        if begin >= end {
            return Err(Error::Protocol("ring bounds must increase".into()));
        }
        Ok(Self { begin, end })
    }

    /// Number of bytes in the ring, always positive.
    #[must_use]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.begin)
    }

    /// Whether the ring is empty. Validated rings are never empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        false
    }

    /// Whether an address belongs to the region, excluding its upper bound.
    #[must_use]
    pub const fn contains(self, address: u32) -> bool {
        address >= self.begin && address < self.end
    }

    fn offset(self, address: u32) -> Result<u32> {
        if !self.contains(address) {
            return Err(Error::Protocol(format!(
                "address {address:#x} outside ring"
            )));
        }
        address
            .checked_sub(self.begin)
            .ok_or_else(|| Error::Protocol("ring offset underflow".into()))
    }

    fn address(self, relative: u64) -> Result<u32> {
        let offset = relative
            .checked_rem(u64::from(self.len()))
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| Error::Protocol("ring offset range".into()))?;
        self.begin
            .checked_add(offset)
            .ok_or_else(|| Error::Protocol("ring address overflow".into()))
    }

    /// Advances by bytes, allowing multiple revolutions.
    ///
    /// # Errors
    /// Rejects an address outside the ring, including the exclusive upper bound.
    pub fn increment(self, address: u32, amount: u32) -> Result<u32> {
        let relative = u64::from(self.offset(address)?).saturating_add(u64::from(amount));
        self.address(relative)
    }

    /// Moves backwards by bytes, allowing multiple revolutions.
    ///
    /// # Errors
    /// Rejects an address outside the ring.
    pub fn decrement(self, address: u32, amount: u32) -> Result<u32> {
        let length = u64::from(self.len());
        let shift = u64::from(amount)
            .checked_rem(length)
            .ok_or_else(|| Error::Protocol("empty ring".into()))?;
        let relative = u64::from(self.offset(address)?)
            .saturating_add(length)
            .checked_sub(shift)
            .ok_or_else(|| Error::Protocol("ring decrement underflow".into()))?;
        self.address(relative)
    }

    /// Forward distance in bytes. Identical pointers mean zero, not a full ring.
    ///
    /// # Errors
    /// Rejects either pointer outside the ring.
    pub fn distance(self, from: u32, to: u32) -> Result<u32> {
        let relative = u64::from(self.offset(to)?)
            .saturating_add(u64::from(self.len()))
            .checked_sub(u64::from(self.offset(from)?))
            .ok_or_else(|| Error::Protocol("ring distance underflow".into()))?;
        let distance = relative
            .checked_rem(u64::from(self.len()))
            .ok_or_else(|| Error::Protocol("empty ring".into()))?;
        u32::try_from(distance).map_err(|_| Error::Protocol("ring distance overflow".into()))
    }

    /// Splits at most one revolution into absolute, nonwrapping memory ranges.
    ///
    /// # Errors
    /// Rejects an outside pointer or a length greater than the region size.
    pub fn segments(self, from: u32, length: u32) -> Result<(Range<u32>, Option<Range<u32>>)> {
        self.offset(from)?;
        if length > self.len() {
            return Err(Error::Protocol("ring span exceeds region".into()));
        }
        let first = length.min(self.end.saturating_sub(from));
        let end = from
            .checked_add(first)
            .ok_or_else(|| Error::Protocol("ring span overflow".into()))?;
        let remaining = length.saturating_sub(first);
        let second = if remaining == 0 {
            None
        } else {
            Some(
                self.begin
                    ..self
                        .begin
                        .checked_add(remaining)
                        .ok_or_else(|| Error::Protocol("ring span overflow".into()))?,
            )
        };
        Ok((from..end, second))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_high_addresses_and_splits_complete_revolutions() -> Result<()> {
        let ring = Ring::new(0xffff_ff00, u32::MAX)?;
        assert_eq!(ring.increment(0xffff_fffe, 2)?, 0xffff_ff01);
        assert_eq!(ring.decrement(0xffff_ff00, 1)?, 0xffff_fffe);
        assert_eq!(ring.distance(0xffff_fffe, 0xffff_ff01)?, 2);
        assert_eq!(ring.distance(0xffff_ff00, 0xffff_ff00)?, 0);
        assert_eq!(ring.increment(0xffff_ff00, ring.len())?, 0xffff_ff00);
        assert_eq!(ring.decrement(0xffff_ff00, u32::MAX)?, 0xffff_ff00);
        assert_eq!(
            ring.segments(0xffff_fffe, ring.len())?,
            (0xffff_fffe..u32::MAX, Some(0xffff_ff00..0xffff_fffe))
        );
        assert!(ring.increment(u32::MAX, 1).is_err());
        assert!(Ring::new(5, 5).is_err());
        assert!(ring.segments(0xffff_ff00, 256).is_err());
        Ok(())
    }
}
