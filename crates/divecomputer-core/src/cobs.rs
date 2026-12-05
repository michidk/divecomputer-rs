//! Consistent Overhead Byte Stuffing, without stream delimiters.
use crate::{Error, Result};
use alloc::vec::Vec;
/// Encodes a payload. Callers supply any stream delimiters separately.
#[must_use]
pub fn encode(data: &[u8]) -> Vec<u8> {
    let mut output = alloc::vec![0];
    let mut code_index = 0usize;
    let mut code = 1u8;
    for byte in data {
        if *byte == 0 {
            if let Some(slot) = output.get_mut(code_index) {
                *slot = code;
            }
            code_index = output.len();
            output.push(0);
            code = 1;
        } else {
            output.push(*byte);
            code = code.saturating_add(1);
            if code == 255 {
                if let Some(slot) = output.get_mut(code_index) {
                    *slot = code;
                }
                code_index = output.len();
                output.push(0);
                code = 1;
            }
        }
    }
    if let Some(slot) = output.get_mut(code_index) {
        *slot = code;
    }
    output
}
/// Decodes one payload, rejecting zero codes, truncated runs and output over `maximum`.
///
/// # Errors
/// Returns a protocol error for invalid encoding or exceeded output limits.
pub fn decode(data: &[u8], maximum: usize) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let code = *data
            .get(offset)
            .ok_or_else(|| Error::Protocol("COBS code".into()))?;
        offset = offset.saturating_add(1);
        if code == 0 {
            return Err(Error::Protocol("COBS zero code".into()));
        }
        let length = usize::from(code).saturating_sub(1);
        let end = offset
            .checked_add(length)
            .ok_or_else(|| Error::Protocol("COBS run overflow".into()))?;
        let run = data
            .get(offset..end)
            .ok_or_else(|| Error::Protocol("COBS truncated run".into()))?;
        if run.contains(&0) {
            return Err(Error::Protocol("COBS zero inside run".into()));
        }
        let zero = code != 255 && end < data.len();
        if output
            .len()
            .saturating_add(length)
            .saturating_add(usize::from(zero))
            > maximum
        {
            return Err(Error::Protocol("COBS output limit".into()));
        }
        output.extend(run);
        if zero {
            output.push(0);
        }
        offset = end;
    }
    if data.is_empty() {
        return Err(Error::Protocol("COBS empty encoding".into()));
    }
    Ok(output)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vectors_long_runs_and_limits() -> Result<()> {
        assert_eq!(
            encode(&[6, 0, 0xa7, 0x13, 0x3b, 0x75]),
            [2, 6, 5, 0xa7, 0x13, 0x3b, 0x75]
        );
        for size in [0, 1, 253, 254, 255, 508] {
            let data = alloc::vec![1;size];
            assert_eq!(decode(&encode(&data), size)?, data);
        }
        assert_eq!(decode(&encode(&[0, 1, 0, 0]), 4)?, [0, 1, 0, 0]);
        assert!(decode(&[3, 1], 10).is_err());
        assert!(decode(&[0], 10).is_err());
        assert!(decode(&[2, 0], 10).is_err());
        assert!(decode(&[2, 1], 0).is_err());
        Ok(())
    }
}
