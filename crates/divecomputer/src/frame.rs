//! Shared length-prefixed, XMODEM-CRC frames used by stream protocols.
use crate::{Error, Result, bytes::Reader, checksum::CRC_16_XMODEM};
use alloc::{vec, vec::Vec};
fn malformed() -> Error {
    crate::error::invalid("length-prefixed XMODEM frame: invalid header, length, CRC or trailer")
}
/// Encodes `7E 00 length-le32 command payload crc-be16 00 00`.
/// CRC covers the type, length, command and payload.
///
/// # Errors
/// Rejects payloads exceeding `maximum` or the 32-bit wire length.
pub fn encode_xmodem32(command: u8, payload: &[u8], maximum: usize) -> Result<Vec<u8>> {
    if payload.len() > maximum {
        return Err(malformed());
    }
    let length = u32::try_from(payload.len()).map_err(|_| malformed())?;
    let mut frame = vec![0x7e, 0];
    frame.extend(length.to_le_bytes());
    frame.push(command);
    frame.extend(payload);
    let crc = CRC_16_XMODEM.checksum(frame.get(1..).ok_or_else(malformed)?);
    frame.extend(crc.to_be_bytes());
    frame.extend([0; 2]);
    Ok(frame)
}
/// Validates one complete frame, borrowing its payload.
///
/// # Errors
/// Rejects wrong length/type/command, CRC, trailer or payloads over `maximum`.
pub fn decode_xmodem32(frame: &[u8], command: u8, maximum: usize) -> Result<&[u8]> {
    let r = Reader::new(frame);
    let length = usize::try_from(r.u32_le(2)?).map_err(|_| malformed())?;
    if length > maximum
        || length.saturating_add(11) != frame.len()
        || r.u8(0)? != 0x7e
        || r.u8(1)? != 0
        || r.u8(6)? != command
    {
        return Err(malformed());
    }
    if CRC_16_XMODEM.checksum(r.slice(1, length.saturating_add(6))?)
        != r.u16_be(length.saturating_add(7))?
        || r.slice(length.saturating_add(9), 2)? != [0, 0]
    {
        return Err(malformed());
    }
    r.slice(7, length)
}
/// Reads one frame with a bounded start-marker search and validated length before allocation.
/// The first byte may take 15 seconds. Payload reads use a one-second timeout and
/// chunks of at most 1000 bytes. At most 512 noise bytes precede a frame.
///
/// # Errors
/// Propagates transport failures and rejects invalid/oversized frames.
pub async fn read_xmodem32(
    stream: &mut impl crate::transport::ByteStream,
    command: u8,
    maximum: usize,
) -> Result<Vec<u8>> {
    use crate::transport::read_exact;
    use core::time::Duration;
    let mut byte = [0];
    let mut found = false;
    for _ in 0..512 {
        read_exact(stream, &mut byte, Duration::from_secs(15)).await?;
        if byte == [0x7e] {
            found = true;
            break;
        }
    }
    if !found {
        return Err(malformed());
    }
    let mut header = [0; 6];
    read_exact(stream, &mut header, Duration::from_secs(1)).await?;
    let length = usize::try_from(Reader::new(&header).u32_le(1)?).map_err(|_| malformed())?;
    if length > maximum {
        return Err(malformed());
    }
    let mut frame = vec![0x7e];
    frame.extend(header);
    let tail_length = length.checked_add(4).ok_or_else(malformed)?;
    let mut tail = vec![0; tail_length];
    for chunk in tail.chunks_mut(1000) {
        read_exact(stream, chunk, Duration::from_secs(1)).await?;
    }
    frame.extend(tail);
    Ok(decode_xmodem32(&frame, command, maximum)?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn specification_requests_and_corruption() -> Result<()> {
        let packet = encode_xmodem32(0x53, &[], 2)?;
        assert_eq!(
            packet,
            alloc::vec![0x7e, 0, 0, 0, 0, 0, 0x53, 0x6a, 0x96, 0, 0]
        );
        assert_eq!(decode_xmodem32(&packet, 0x53, 2)?, [0u8; 0]);
        for i in 0..packet.len() {
            let mut corrupt = packet.clone();
            let byte = corrupt.get_mut(i).ok_or_else(malformed)?;
            *byte ^= 1;
            assert!(decode_xmodem32(&corrupt, 0x53, 2).is_err());
        }
        assert!(encode_xmodem32(0x58, &[0; 3], 2).is_err());
        Ok(())
    }
}
