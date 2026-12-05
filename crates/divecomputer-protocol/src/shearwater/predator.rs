//! Full-memory extraction from the Predator's 128-byte log ring.
//! See the family specification's Memory layout and Download procedure sections.

use alloc::{format, vec::Vec};
use core::ops::ControlFlow;
use divecomputer_core::{Error, Result, bytes::Reader, dive::RawDive, ring::Ring};

use super::{Identity, Model};

pub(super) const ADDRESS: u32 = 0xDD00_0000;
pub(super) const MEMORY_SIZE: usize = 0x20080;
const RING_SIZE: u32 = 0x1F600;
const BLOCK_SIZE: u32 = 128;
const IDENTITY_OFFSET: usize = 0x20000;
const OPEN: [u8; 2] = [0xFF, 0xFF];
const CLOSE: [u8; 2] = [0xFF, 0xFE];

fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Shearwater Predator: {message}"))
}

#[derive(Debug)]
pub(super) struct Memory(Vec<u8>);

impl Memory {
    pub(super) fn new(data: Vec<u8>) -> Result<Self> {
        validate(&data)?;
        Ok(Self(data))
    }

    pub(super) fn identity(&self) -> Result<Identity> {
        let reader = Reader::new(identity_block(&self.0)?);
        let firmware = reader.u8(10)?;
        if firmware >> 4 > 9 || firmware & 0x0F > 9 {
            return Err(invalid("identity firmware is not BCD"));
        }
        Ok(Identity {
            serial: reader.u32_be(2)?,
            firmware: format!("{}{}", firmware >> 4, firmware & 0x0F),
            model: Model::Predator,
            dive_base: ADDRESS,
        })
    }

    pub(super) fn download(
        &self,
        fingerprint: Option<&[u8]>,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        extract_predator(&self.0, fingerprint, on_dive)
    }
}

fn identity_block(data: &[u8]) -> Result<&[u8]> {
    Reader::new(data).slice(IDENTITY_OFFSET, 128)
}

fn validate(data: &[u8]) -> Result<()> {
    if data.len() != MEMORY_SIZE {
        return Err(invalid("full memory must contain exactly 0x20080 bytes"));
    }
    let identity = identity_block(data)?;
    if !identity.starts_with(&[0xFF, 0xFD]) {
        return Err(invalid("identity block lacks the final-block marker"));
    }
    if Reader::new(identity).u8(13)? != 2 {
        return Err(Error::Unsupported(
            "full-memory extraction requires Predator model 2",
        ));
    }
    Ok(())
}

fn block(data: &[u8], offset: u32) -> Result<&[u8]> {
    let offset = usize::try_from(offset).map_err(|_| invalid("ring address exceeds memory"))?;
    Reader::new(data).slice(offset, 128)
}

fn erased(block: &[u8]) -> bool {
    block.iter().all(|byte| *byte == 0xFF)
}

// Select a complete pair. An unfinished new opening must not displace the newest
// completed dive, and an overwritten oldest closing has no opening to pair with.
fn newest_end(data: &[u8], ring: Ring) -> Result<Option<u32>> {
    let mut newest = None;
    let mut offset = 0;
    while offset < RING_SIZE {
        let closing = block(data, offset)?;
        if closing.starts_with(&CLOSE) {
            let number = Reader::new(closing).u16_be(2)?;
            let mut cursor = ring.decrement(offset, BLOCK_SIZE)?;
            while cursor != offset {
                let preceding = block(data, cursor)?;
                if erased(preceding) || preceding.starts_with(&CLOSE) {
                    break;
                }
                if preceding.starts_with(&OPEN) {
                    if Reader::new(preceding).u16_be(2)? != number {
                        return Err(invalid("opening and closing dive numbers differ"));
                    }
                    if newest.is_none_or(|(previous, _)| number > previous) {
                        newest = Some((number, ring.increment(offset, BLOCK_SIZE)?));
                    }
                    break;
                }
                cursor = ring.decrement(cursor, BLOCK_SIZE)?;
            }
        }
        offset = offset
            .checked_add(BLOCK_SIZE)
            .ok_or_else(|| invalid("ring offset overflow"))?;
    }
    Ok(newest.map(|(_, end)| end))
}

/// Extracts complete Predator dives newest first from an uncompressed memory dump.
/// Appends the original identity block to each record. Stops before a matching
/// four-byte fingerprint, on consumer cancellation, or at erased/overwritten data.
/// The serial byte order follows the existing block-log parser's big-endian policy.
///
/// # Errors
/// Rejects wrong dump lengths, non-Predator identity, malformed identity markers,
/// mismatched opening/closing numbers, and nested closing blocks.
pub fn extract_predator(
    data: &[u8],
    fingerprint: Option<&[u8]>,
    mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
) -> Result<()> {
    validate(data)?;
    if fingerprint.is_some_and(|value| value.len() != 4) {
        return Err(invalid("fingerprint must contain four bytes"));
    }
    let ring = Ring::new(0, RING_SIZE)?;
    let Some(end) = newest_end(data, ring)? else {
        return Ok(());
    };
    let (first, second) = ring.segments(end, ring.len())?;
    let mut ordered = Vec::new();
    for range in core::iter::once(first).chain(second) {
        let length = usize::try_from(range.end.saturating_sub(range.start))
            .map_err(|_| invalid("ring length exceeds memory"))?;
        let start =
            usize::try_from(range.start).map_err(|_| invalid("ring address exceeds memory"))?;
        ordered.extend_from_slice(Reader::new(data).slice(start, length)?);
    }
    let mut pending = Vec::new();
    let mut number = None;
    for part in ordered.rchunks_exact(128) {
        if erased(part) {
            break;
        }
        if part.starts_with(&CLOSE) {
            if number.is_some() {
                return Err(invalid("closing block before matching opening"));
            }
            number = Some(Reader::new(part).u16_be(2)?);
        }
        if let Some(expected) = number {
            pending.push(part);
            if part.starts_with(&OPEN) {
                let reader = Reader::new(part);
                if reader.u16_be(2)? != expected {
                    return Err(invalid("opening and closing dive numbers differ"));
                }
                let recorded = reader.slice(12, 4)?;
                if fingerprint == Some(recorded) {
                    break;
                }
                let mut record = Vec::new();
                for block in pending.drain(..).rev() {
                    record.extend_from_slice(block);
                }
                record.extend_from_slice(identity_block(data)?);
                if on_dive(RawDive::new(recorded.to_vec(), record)).is_break() {
                    break;
                }
                number = None;
            }
        }
    }
    Ok(())
}
