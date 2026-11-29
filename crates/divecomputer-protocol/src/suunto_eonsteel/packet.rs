//! EON message integrity and HID/HDLC carriage.

use alloc::{format, vec::Vec};
use divecomputer_core::{Error, Result, checksum::CRC_32_ISO_HDLC};

pub(super) const HEADER_SIZE: usize = 12;
pub(super) const MAX_PAYLOAD: usize = 2048;

pub(super) fn invalid(field: &str) -> Error {
    Error::Protocol(format!("Suunto EON: {field}"))
}

pub(super) fn word(data: &[u8], offset: usize) -> Result<u16> {
    data.get(offset..)
        .and_then(<[u8]>::first_chunk::<2>)
        .map(|v| u16::from_le_bytes(*v))
        .ok_or_else(|| Error::Protocol(format!("Suunto EON: truncated u16 at {offset}")))
}

pub(super) fn dword(data: &[u8], offset: usize) -> Result<u32> {
    data.get(offset..)
        .and_then(<[u8]>::first_chunk::<4>)
        .map(|v| u32::from_le_bytes(*v))
        .ok_or_else(|| Error::Protocol(format!("Suunto EON: truncated u32 at {offset}")))
}

pub(super) fn length(value: u32) -> Result<usize> {
    usize::try_from(value).map_err(|_| invalid("length exceeds address space"))
}

pub(super) fn message(command: u16, magic: u32, sequence: u16, payload: &[u8]) -> Result<Vec<u8>> {
    let size = u32::try_from(payload.len()).map_err(|_| invalid("request payload too long"))?;
    if payload.len() > MAX_PAYLOAD {
        return Err(invalid("request payload exceeds limit"));
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&command.to_le_bytes());
    bytes.extend_from_slice(&magic.to_le_bytes());
    bytes.extend_from_slice(&sequence.to_le_bytes());
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.extend_from_slice(payload);
    Ok(bytes)
}

pub(super) fn message_size(bytes: &[u8]) -> Result<usize> {
    let payload = length(dword(bytes, 8)?)?;
    if payload > MAX_PAYLOAD {
        return Err(invalid("reply payload exceeds 2048 bytes"));
    }
    payload
        .checked_add(HEADER_SIZE)
        .ok_or_else(|| invalid("message length overflow"))
}

pub(super) fn hid_request(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() > 62 {
        return Err(invalid("HID request exceeds one report"));
    }
    let mut report = Vec::new();
    report.push(0x3f);
    report.push(u8::try_from(bytes.len()).map_err(|_| invalid("HID request length"))?);
    report.extend_from_slice(bytes);
    // Some devices ignore these padding bytes; include the documented CRC when it fits.
    if bytes.len() <= 58 {
        report.extend_from_slice(&CRC_32_ISO_HDLC.checksum(bytes).to_le_bytes());
    }
    report.resize(64, 0);
    Ok(report)
}

pub(super) fn hid_payload(report: &[u8]) -> Result<&[u8]> {
    if report.len() != 64 || report.first() != Some(&0x3f) {
        return Err(invalid("HID report must be 64 bytes with ID 3F"));
    }
    let count = usize::from(*report.get(1).ok_or_else(|| invalid("HID length missing"))?);
    if count == 0 || count > 62 {
        return Err(invalid("invalid HID valid-byte count"));
    }
    report
        .get(2..)
        .and_then(|p| p.get(..count))
        .ok_or_else(|| invalid("truncated HID report"))
}

pub(super) fn ble_request(bytes: &[u8]) -> Vec<u8> {
    let mut frame = Vec::new();
    frame.push(0x7e);
    for byte in bytes
        .iter()
        .copied()
        .chain(CRC_32_ISO_HDLC.checksum(bytes).to_le_bytes())
    {
        if matches!(byte, 0x7e | 0x7d) {
            frame.push(0x7d);
            frame.push(byte ^ 0x20);
        } else {
            frame.push(byte);
        }
    }
    frame.push(0x7e);
    frame
}

pub(super) enum Frame {
    Message(Vec<u8>),
    BadChecksum,
}

#[derive(Default)]
pub(super) struct BleDecoder {
    started: bool,
    escaped: bool,
    bytes: Vec<u8>,
}

impl BleDecoder {
    pub(super) fn push(&mut self, byte: u8) -> Result<Option<Frame>> {
        if byte == 0x7e {
            if self.escaped {
                return Err(invalid("HDLC escape followed by delimiter"));
            }
            if !self.started || self.bytes.is_empty() {
                self.started = true;
                return Ok(None);
            }
            self.started = false;
            let mut bytes = core::mem::take(&mut self.bytes);
            let size = bytes
                .len()
                .checked_sub(4)
                .ok_or_else(|| invalid("HDLC frame lacks CRC"))?;
            let crc = dword(&bytes, size)?;
            bytes.truncate(size);
            if CRC_32_ISO_HDLC.checksum(&bytes) != crc {
                return Ok(Some(Frame::BadChecksum));
            }
            return Ok(Some(Frame::Message(bytes)));
        }
        if !self.started {
            return Ok(None);
        }
        if self.escaped {
            if byte != 0x5e && byte != 0x5d {
                return Err(invalid("invalid HDLC escape"));
            }
            self.bytes.push(byte ^ 0x20);
            self.escaped = false;
        } else if byte == 0x7d {
            self.escaped = true;
        } else {
            self.bytes.push(byte);
        }
        if self.bytes.len() > HEADER_SIZE + MAX_PAYLOAD + 4 {
            return Err(invalid("HDLC frame exceeds limit"));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spec_init_vector() -> Result<()> {
        let bytes = message(0, 1, 0, &[2, 0, 42, 0])?;
        assert_eq!(CRC_32_ISO_HDLC.checksum(&bytes), 0x309c_a07a);
        let mut decoder = BleDecoder::default();
        let mut result = None;
        for byte in ble_request(&bytes) {
            if let Some(Frame::Message(value)) = decoder.push(byte)? {
                result = Some(value);
            }
        }
        assert_eq!(result, Some(bytes));
        Ok(())
    }
    #[test]
    fn rejects_bad_carriage() {
        assert!(hid_payload(&[0x3f, 63]).is_err());
        let mut decoder = BleDecoder::default();
        assert!(decoder.push(0x7e).is_ok());
        assert!(decoder.push(0x7d).is_ok());
        assert!(decoder.push(0x7e).is_err());
    }
}

#[cfg(test)]
mod malformed_tests {
    use super::*;

    #[test]
    fn stuffing_roundtrip_and_crc_failure() -> Result<()> {
        let bytes = message(0x7d7e, 0x7e7d_0005, 0x7e7d, &[0x7d, 0x7e])?;
        let frame = ble_request(&bytes);
        let mut decoder = BleDecoder::default();
        let mut result = None;
        for byte in frame {
            if let Some(Frame::Message(bytes)) = decoder.push(byte)? {
                result = Some(bytes);
            }
        }
        assert_eq!(result, Some(bytes.clone()));
        let mut damaged = ble_request(&bytes);
        // The unescaped magic low byte is 05; changing it keeps framing valid.
        let byte = damaged
            .get_mut(5)
            .ok_or_else(|| invalid("test frame too short"))?;
        *byte ^= 1;
        let mut decoder = BleDecoder::default();
        let mut rejected = false;
        for byte in damaged {
            match decoder.push(byte) {
                Ok(Some(Frame::BadChecksum)) | Err(_) => {
                    rejected = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(rejected);
        Ok(())
    }

    #[test]
    fn hid_report_lengths_and_frame_limits() -> Result<()> {
        for count in [0, 63, 64, 255] {
            let mut report = alloc::vec![0;64];
            *report.first_mut().ok_or_else(|| invalid("test report"))? = 0x3f;
            *report.get_mut(1).ok_or_else(|| invalid("test report"))? = count;
            assert!(hid_payload(&report).is_err());
        }
        let mut decoder = BleDecoder::default();
        decoder.push(0x7e)?;
        let mut rejected = false;
        for _ in 0..HEADER_SIZE + MAX_PAYLOAD + 5 {
            if decoder.push(1).is_err() {
                rejected = true;
                break;
            }
        }
        assert!(rejected);
        Ok(())
    }
}
