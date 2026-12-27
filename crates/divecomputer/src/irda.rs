//! Bounded SIR framing from the [IrDA transport specification](https://michidk.github.io/divecomputer-rs/spec/transports/irda.html).
//! The `link` module adds an experimental primary-side link stack. USB dongle drivers
//! remain separate from this physical framing codec.
use crate::{Error, Result, checksum::CRC_16_IBM_SDLC};
use alloc::vec::Vec;

const BOF: u8 = 0xc0;
const EOF: u8 = 0xc1;
const ESCAPE: u8 = 0x7d;
const MAX_FRAME: usize = 65_535;
fn malformed() -> Error {
    crate::error::invalid("IrDA SIR framing, size or FCS")
}
/// Wraps an `IrLAP` frame including its address and control bytes in SIR delimiters.
/// `extra_bofs` prepends that many FF synchronization bytes. The two-byte little-endian
/// FCS and all C0/C1/7D bytes are escaped. No leading or trailing data is discarded.
///
/// # Errors
/// Rejects frames shorter than two bytes or larger than 65,535 bytes.
pub fn encode(frame: &[u8], extra_bofs: u8) -> Result<Vec<u8>> {
    if !(2..=MAX_FRAME).contains(&frame.len()) {
        return Err(malformed());
    }
    let mut output = alloc::vec![0xff;usize::from(extra_bofs)];
    output.push(BOF);
    for byte in frame
        .iter()
        .copied()
        .chain(CRC_16_IBM_SDLC.checksum(frame).to_le_bytes())
    {
        if matches!(byte, BOF | EOF | ESCAPE) {
            output.extend([ESCAPE, byte ^ 0x20]);
        } else {
            output.push(byte);
        }
    }
    output.push(EOF);
    Ok(output)
}
/// Incremental SIR decoder with an explicit unescaped `IrLAP` frame limit.
/// Noise before BOF is ignored. A new BOF discards any unfinished frame. Errors
/// discard the current frame and wait for a new BOF. Each completed frame has a
/// checked FCS and contains only address, control and unchanged information bytes.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct SirDecoder {
    maximum: usize,
    frame: Vec<u8>,
    active: bool,
    escaped: bool,
}
impl SirDecoder {
    /// Constructs a decoder with a frame limit from 2 through 65,535 bytes.
    /// The two FCS bytes do not count toward the limit.
    ///
    /// # Errors
    /// Rejects frame limits outside the supported range.
    pub fn new(maximum: usize) -> Result<Self> {
        if !(2..=MAX_FRAME).contains(&maximum) {
            return Err(malformed());
        }
        Ok(Self {
            maximum,
            frame: Vec::new(),
            active: false,
            escaped: false,
        })
    }
    /// Consumes one wire byte and returns one CRC-validated frame when EOF arrives.
    ///
    /// # Errors
    /// Rejects truncated frames, invalid escape sequences, FCS errors and oversized frames.
    pub fn push(&mut self, byte: u8) -> Result<Option<Vec<u8>>> {
        if byte == BOF {
            self.frame.clear();
            self.active = true;
            self.escaped = false;
            return Ok(None);
        }
        if !self.active {
            return Ok(None);
        }
        if byte == EOF {
            self.active = false;
            if self.escaped || self.frame.len() < 4 {
                self.frame.clear();
                return Err(malformed());
            }
            let end = self.frame.len().saturating_sub(2);
            let payload = self.frame.get(..end).ok_or_else(malformed)?;
            let fcs = self
                .frame
                .get(end..)
                .and_then(|bytes| bytes.first_chunk::<2>())
                .ok_or_else(malformed)?;
            if CRC_16_IBM_SDLC.checksum(payload) != u16::from_le_bytes(*fcs) {
                self.frame.clear();
                return Err(malformed());
            }
            self.frame.truncate(end);
            return Ok(Some(core::mem::take(&mut self.frame)));
        }
        let decoded = if self.escaped {
            self.escaped = false;
            let decoded = byte ^ 0x20;
            if !matches!(decoded, BOF | EOF | ESCAPE) {
                self.active = false;
                self.frame.clear();
                return Err(malformed());
            }
            decoded
        } else if byte == ESCAPE {
            self.escaped = true;
            return Ok(None);
        } else {
            byte
        };
        if self.frame.len() >= self.maximum.saturating_add(2) {
            self.active = false;
            self.frame.clear();
            return Err(malformed());
        }
        self.frame.push(decoded);
        Ok(None)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn decode(decoder: &mut SirDecoder, wire: &[u8]) -> Vec<Result<Vec<u8>>> {
        wire.iter()
            .filter_map(|byte| decoder.push(*byte).transpose())
            .collect()
    }
    #[test]
    fn specification_rr_and_discovery_vectors() -> Result<()> {
        assert_eq!(encode(&[0x55, 0x11], 0)?, [0xc0, 0x55, 0x11, 0, 0xa3, 0xc1]);
        let discovery = [
            0xff, 0x3f, 1, 0x12, 0x34, 0x56, 0x78, 0xff, 0xff, 0xff, 0xff, 1, 0, 0,
        ];
        let wire = [
            0xc0, 0xff, 0x3f, 1, 0x12, 0x34, 0x56, 0x78, 0xff, 0xff, 0xff, 0xff, 1, 0, 0, 0xb3,
            0xca, 0xc1,
        ];
        assert_eq!(encode(&discovery, 0)?, wire);
        assert_eq!(
            decode(&mut SirDecoder::new(32)?, &wire),
            [Ok(discovery.to_vec())]
        );
        Ok(())
    }
    #[test]
    fn every_byte_round_trips_with_noise_and_fragmented_input() -> Result<()> {
        let data: Vec<_> = (0..=255).collect();
        let wire = encode(&data, 11)?;
        let mut decoder = SirDecoder::new(256)?;
        assert_eq!(
            decode(&mut decoder, &[9, 0xc1, 0x7d]),
            Vec::<Result<Vec<u8>>>::new()
        );
        let frames: Vec<_> = wire
            .chunks(7)
            .flat_map(|chunk| decode(&mut decoder, chunk))
            .collect();
        assert_eq!(frames, [Ok(data)]);
        Ok(())
    }
    #[test]
    fn corruption_limits_and_resynchronization() -> Result<()> {
        assert!(SirDecoder::new(1).is_err());
        assert!(SirDecoder::new(MAX_FRAME.saturating_add(1)).is_err());
        assert!(encode(&[1], 0).is_err());
        let mut bad = encode(&[0x55, 0x11], 0)?;
        *bad.get_mut(2).ok_or_else(malformed)? ^= 1;
        let mut decoder = SirDecoder::new(2)?;
        assert!(
            decode(&mut decoder, &bad)
                .first()
                .is_some_and(Result::is_err)
        );
        assert!(
            decode(&mut decoder, &[0xc0, 1, 0x7d, 2])
                .first()
                .is_some_and(Result::is_err)
        );
        assert!(
            decode(&mut decoder, &[0xc0, 1, 2, 3, 4, 5])
                .first()
                .is_some_and(Result::is_err)
        );
        assert!(
            decode(&mut decoder, &[0xc0, 1, 0x7d, 0xc1])
                .first()
                .is_some_and(Result::is_err)
        );
        assert_eq!(
            decode(&mut decoder, &encode(&[0x55, 0x11], 0)?),
            [Ok(alloc::vec![0x55, 0x11])]
        );
        assert_eq!(
            decode(&mut decoder, &[0xc0, 1, 2, 0xc0]),
            Vec::<Result<Vec<u8>>>::new()
        );
        assert_eq!(
            decode(&mut decoder, &encode(&[0x55, 0x11], 0)?),
            [Ok(alloc::vec![0x55, 0x11])]
        );
        Ok(())
    }
}

/// Primary-side link stack over checked physical frames.
pub mod link;
