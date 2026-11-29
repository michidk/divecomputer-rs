//! Frame codec from the family specification's Framing and integrity section.
use super::invalid;
use alloc::vec::Vec;
use divecomputer_core::{Error, Result, checksum::CRC_16_IBM_3740};

/// Encodes a 1..255 byte payload, including command byte, with big-endian CCITT CRC.
/// Returns an error for empty or oversized payloads.
///
/// # Errors
/// Rejects payload lengths outside the wire range.
pub fn encode(payload: &[u8]) -> Result<Vec<u8>> {
    let length = u8::try_from(payload.len()).map_err(|_| invalid("payload exceeds 255 bytes"))?;
    if length == 0 {
        return Err(invalid("empty payload"));
    }
    let mut frame = Vec::with_capacity(payload.len().saturating_add(4));
    frame.extend_from_slice(&[0x55, length]);
    frame.extend_from_slice(payload);
    frame.extend_from_slice(&CRC_16_IBM_3740.checksum(&frame).to_be_bytes());
    Ok(frame)
}

/// Checks one complete reply frame and returns its payload, including echo and status.
/// Rejects bad start, length, trailing bytes and CRC. CRC errors remain distinguishable
/// from other failures through [`FrameError`].
///
/// # Errors
/// Rejects missing framing, inconsistent lengths and CRC mismatches.
pub fn decode(frame: &[u8]) -> core::result::Result<&[u8], FrameError> {
    let [0x55, length, ..] = frame else {
        return Err(FrameError::Format);
    };
    if *length < 2 || frame.len() != usize::from(*length).saturating_add(4) {
        return Err(FrameError::Format);
    }
    let end = usize::from(*length).saturating_add(2);
    let body = frame.get(..end).ok_or(FrameError::Format)?;
    let crc = frame
        .get(end..)
        .and_then(|b| b.first_chunk::<2>())
        .ok_or(FrameError::Format)?;
    if CRC_16_IBM_3740.checksum(body) != u16::from_be_bytes(*crc) {
        return Err(FrameError::Checksum);
    }
    frame.get(2..end).ok_or(FrameError::Format)
}

/// Framing failures, separated so sessions retry only corrupt frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FrameError {
    /// Missing start, invalid length, truncation or trailing bytes.
    Format,
    /// CRC-16/IBM-3740 mismatch.
    Checksum,
}

/// Validates command echo, status and exact ACK data size.
/// NAK errors preserve the command and device error code.
///
/// # Errors
/// Rejects bad command echoes, NAK statuses and unexpected payload lengths.
pub fn reply(payload: &[u8], command: u8, expected: usize) -> Result<&[u8]> {
    let Some((&echo, rest)) = payload.split_first() else {
        return Err(invalid("empty reply"));
    };
    let Some((&status, data)) = rest.split_last() else {
        return Err(invalid("missing reply status"));
    };
    if echo != command {
        return Err(invalid("reply command echo mismatch"));
    }
    match status {
        0x06 if data.len() == expected => Ok(data),
        0x15 if data.len() == 1 => Err(Error::Rejected {
            command,
            code: *data.first().ok_or_else(|| invalid("NAK code"))?,
        }),
        _ => Err(invalid("reply status or data length")),
    }
}
