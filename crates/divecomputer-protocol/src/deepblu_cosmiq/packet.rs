//! COSMIQ ASCII framing from the family's Framing and integrity section.

use super::invalid;
use alloc::vec::Vec;
use divecomputer_core::{Result, checksum::Sum8};

/// Maximum data bytes in one COSMIQ line (Transport parameters).
pub const MAX_DATA: usize = 20;
/// Maximum encoded line size, including marker and newline.
pub const MAX_LINE: usize = 48;

/// Encodes a host command as uppercase ASCII with a negated sum8 checksum.
///
/// # Errors
/// Rejects payloads longer than 20 bytes.
pub fn encode(command: u8, data: &[u8]) -> Result<Vec<u8>> {
    if data.len() > MAX_DATA {
        return Err(invalid("frame data exceeds 20 bytes"));
    }
    let length =
        u8::try_from(data.len().saturating_mul(2)).map_err(|_| invalid("frame length overflow"))?;
    let mut sum = Sum8::of(&[command, length]);
    sum.update(data);
    let mut line = Vec::new();
    line.push(b'#');
    for byte in [command, sum.negated(), length]
        .into_iter()
        .chain(data.iter().copied())
    {
        line.push(hex(byte >> 4));
        line.push(hex(byte & 15));
    }
    line.push(b'\n');
    Ok(line)
}

const fn hex(nibble: u8) -> u8 {
    if nibble < 10 {
        b'0'.wrapping_add(nibble)
    } else {
        b'A'.wrapping_add(nibble.wrapping_sub(10))
    }
}

fn nibble(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte.wrapping_sub(b'0')),
        b'A'..=b'F' => Ok(byte.wrapping_sub(b'A').wrapping_add(10)),
        _ => Err(invalid("frame contains non-uppercase hex")),
    }
}

/// Validates a complete device line, including its echoed command and checksum.
/// Returns only the decoded data bytes.
///
/// # Errors
/// Rejects invalid markers, lengths, hex digits, checksums or command echoes.
pub fn decode(line: &[u8], command: u8) -> Result<Vec<u8>> {
    if line.len() < 8
        || line.len() > MAX_LINE
        || line.len() % 2 != 0
        || line.first() != Some(&b'$')
        || line.last() != Some(&b'\n')
    {
        return Err(invalid("invalid frame boundary or length"));
    }
    let body = line
        .get(1..line.len().saturating_sub(1))
        .ok_or_else(|| invalid("frame body"))?;
    let mut decoded = Vec::new();
    for pair in body.chunks_exact(2) {
        let [high, low] = pair else {
            return Err(invalid("incomplete hex byte"));
        };
        decoded.push((nibble(*high)? << 4) | nibble(*low)?);
    }
    let [echo, _, length, data @ ..] = decoded.as_slice() else {
        return Err(invalid("frame prefix"));
    };
    if *echo != command {
        return Err(invalid("frame command mismatch"));
    }
    if usize::from(*length) != data.len().saturating_mul(2) {
        return Err(invalid("frame data length mismatch"));
    }
    if Sum8::of(&decoded).value() != 0 {
        return Err(invalid("frame checksum mismatch"));
    }
    Ok(data.to_vec())
}
