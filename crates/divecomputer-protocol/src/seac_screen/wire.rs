use super::invalid;
use alloc::{vec, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    checksum::CRC_16_IBM_3740,
    transport::{ByteStream, PacketLink},
};
/// Encodes the complete Seac request and big-endian CRC16.
/// # Errors
/// Arguments exceed the maximum documented eight-byte command payload.
pub fn encode_request(command: u16, data: &[u8]) -> Result<Vec<u8>> {
    if data.len() > 8 {
        return Err(invalid("request argument length"));
    }
    let length =
        u16::try_from(data.len().saturating_add(6)).map_err(|_| invalid("request length"))?;
    let mut frame = vec![0x55];
    frame.extend(length.to_be_bytes());
    frame.extend(command.to_be_bytes());
    frame.extend(data);
    frame.extend(CRC_16_IBM_3740.checksum(&frame).to_be_bytes());
    Ok(frame)
}
/// Checks response CRC, command echo, exact size and ACK/NAK.
/// # Errors
/// Invalid framing/CRC or device NAK. `Rejected.command` retains the command's low byte.
pub fn decode_response(frame: &[u8], command: u16, expected: usize) -> Result<&[u8]> {
    let r = Reader::new(frame);
    if frame.len() < 8
        || r.u8(0)? != 0x55
        || usize::from(r.u16_be(1)?).checked_add(1) != Some(frame.len())
        || r.u16_be(3)? != command
        || CRC_16_IBM_3740.checksum(frame) != 0
    {
        return Err(invalid("response frame, command or CRC"));
    }
    let status = r.u8(frame.len().saturating_sub(3))?;
    let length = frame.len().saturating_sub(8);
    let payload = r.slice(5, length)?;
    if status == 0x30 {
        if payload.len() != 1 {
            return Err(invalid("NAK payload length"));
        }
        return Err(Error::Rejected {
            command: command
                .to_be_bytes()
                .get(1)
                .copied()
                .ok_or_else(|| invalid("command byte"))?,
            code: r.u8(5)?,
        });
    }
    if status != 9 || length != expected {
        return Err(invalid("ACK status or payload length"));
    }
    Ok(payload)
}
/// Tablet BLE adapter implementing its documented stream and 244-byte write chunking.
/// Notifications are concatenated; all pending bytes must be consumed before a purge.
/// Empty or over-2056-byte notifications are rejected. Characteristic selection is caller-owned.
pub struct BleStream<P> {
    link: P,
    pending: Vec<u8>,
    cursor: usize,
}
impl<P> BleStream<P> {
    /// Wraps an already connected link with notifications enabled.
    pub const fn new(link: P) -> Self {
        Self {
            link,
            pending: Vec::new(),
            cursor: 0,
        }
    }
    /// Returns the link for disconnection.
    pub fn into_inner(self) -> P {
        self.link
    }
}
impl<P: PacketLink> ByteStream for BleStream<P> {
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let size = self.link.max_packet_len().min(244);
        if size == 0 {
            return Err(invalid("zero BLE write capacity"));
        }
        for chunk in data.chunks(size) {
            self.link.send(chunk).await?;
        }
        Ok(())
    }
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.cursor == self.pending.len() {
            self.pending = self.link.receive(timeout).await?;
            self.cursor = 0;
            if self.pending.is_empty() || self.pending.len() > 2056 {
                return Err(invalid("BLE notification size"));
            }
        }
        let count = buffer
            .len()
            .min(self.pending.len().saturating_sub(self.cursor));
        buffer
            .get_mut(..count)
            .ok_or_else(|| invalid("BLE read buffer"))?
            .copy_from_slice(
                self.pending
                    .get(self.cursor..self.cursor.saturating_add(count))
                    .ok_or_else(|| invalid("BLE read cursor"))?,
            );
        self.cursor = self.cursor.saturating_add(count);
        Ok(count)
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        self.cursor = 0;
        self.link.purge().await
    }
}
