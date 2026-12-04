//! Complete Deep Six frames over transparent BLE/UART notification bytes.
use super::invalid;
use alloc::vec::Vec;
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    checksum::Sum8,
    transport::{ByteStream, MonotonicClock, PacketLink},
};
/// Adapts a transparent byte stream to complete length-delimited protocol frames.
/// Use core `PacketStream` around a native BLE UART to preserve notification tails
/// and split writes. This adapter does not invent service or characteristic UUIDs.
/// Failed or canceled operations poison the adapter. Retain a borrowed underlying
/// stream so its host can await cleanup on every exit path.
pub struct FrameLink<S, C> {
    stream: S,
    clock: C,
    ready: bool,
}
impl<S, C> FrameLink<S, C> {
    /// Wraps an already connected transparent stream, without I/O.
    #[must_use]
    pub const fn new(stream: S, clock: C) -> Self {
        Self {
            stream,
            clock,
            ready: true,
        }
    }
    /// Returns the underlying stream for awaited transport cleanup.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.stream
    }
    fn ready(&self) -> Result<()> {
        if self.ready {
            Ok(())
        } else {
            Err(invalid("framed stream failed or interrupted; reconnect"))
        }
    }
}
impl<S: ByteStream, C: MonotonicClock> FrameLink<S, C> {
    async fn read(&mut self, bytes: &mut [u8], deadline: Duration) -> Result<()> {
        let mut offset = 0;
        while offset < bytes.len() {
            let wait = deadline.saturating_sub(self.clock.now()?);
            if wait.is_zero() {
                return Err(Error::Timeout);
            }
            let tail = bytes
                .get_mut(offset..)
                .ok_or_else(|| invalid("stream offset"))?;
            let count = self.stream.read(tail, wait).await?;
            if self.clock.now()? >= deadline {
                return Err(Error::Timeout);
            }
            if count == 0 || count > tail.len() {
                return Err(invalid("empty or oversized stream read"));
            }
            offset = offset
                .checked_add(count)
                .ok_or_else(|| invalid("stream length"))?;
        }
        Ok(())
    }
}
impl<S: ByteStream, C: MonotonicClock> PacketLink for FrameLink<S, C> {
    fn max_packet_len(&self) -> usize {
        260
    }
    async fn send(&mut self, frame: &[u8]) -> Result<()> {
        self.ready()?;
        let r = divecomputer_core::bytes::Reader::new(frame);
        let length = usize::from(r.u8(3)?)
            .checked_add(5)
            .ok_or_else(|| invalid("frame length"))?;
        if frame.len() != length || Sum8::of(frame).value() != 255 {
            return Err(invalid("outgoing frame"));
        }
        self.ready = false;
        self.stream.write(frame).await?;
        self.ready = true;
        Ok(())
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.ready()?;
        let deadline = self
            .clock
            .now()?
            .checked_add(timeout)
            .ok_or_else(|| invalid("frame deadline"))?;
        self.ready = false;
        let mut header = [0; 4];
        self.read(&mut header, deadline).await?;
        let length = usize::from(*header.last().ok_or_else(|| invalid("frame header"))?)
            .checked_add(1)
            .ok_or_else(|| invalid("frame payload"))?;
        let mut tail = alloc::vec![0;length];
        self.read(&mut tail, deadline).await?;
        let mut frame = header.to_vec();
        frame.extend(tail);
        if Sum8::of(&frame).value() != 255 {
            return Err(invalid("stream frame checksum"));
        }
        self.ready = true;
        Ok(frame)
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        self.ready = false;
        self.stream.purge().await?;
        self.ready = true;
        Ok(())
    }
}
#[cfg(test)]
mod tests;
