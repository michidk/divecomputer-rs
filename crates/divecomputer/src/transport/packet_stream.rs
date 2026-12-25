//! Transparent BLE/UART packet carriage shared by protocol families.
use super::{ByteStream, PacketLink};
use crate::{Error, Result};
use alloc::{format, vec::Vec};
use core::time::Duration;

fn invalid(message: &str) -> Error {
    Error::Protocol(format!("packet stream: {message}"))
}

/// Adapts transparent packets to a byte stream without losing coalesced frames.
/// Outgoing frames are split to at most 20 bytes and the negotiated packet limit.
pub struct PacketStream<P> {
    link: P,
    pending: Vec<u8>,
    offset: usize,
}
impl<P: PacketLink> PacketStream<P> {
    /// Wraps an already connected and subscribed packet link.
    pub const fn new(link: P) -> Self {
        Self {
            link,
            pending: Vec::new(),
            offset: 0,
        }
    }
    /// Whether a partially consumed notification still contains unread bytes.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.offset < self.pending.len()
    }
    /// Returns the underlying link, discarding any unread buffered bytes.
    /// Check `has_pending` before switching to packet-oriented operation.
    pub fn into_inner(self) -> P {
        self.link
    }
}
impl<P: PacketLink> ByteStream for PacketStream<P> {
    async fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        if buf.is_empty() {
            return Err(invalid("empty stream read buffer"));
        }
        if self.offset == self.pending.len() {
            self.pending = self.link.receive(timeout).await?;
            self.offset = 0;
        }
        let remaining = self
            .pending
            .get(self.offset..)
            .ok_or_else(|| invalid("UART buffer offset"))?;
        if remaining.is_empty() {
            return Err(invalid("empty UART notification"));
        }
        let n = remaining.len().min(buf.len());
        let source = remaining
            .get(..n)
            .ok_or_else(|| invalid("UART source range"))?;
        buf.get_mut(..n)
            .ok_or_else(|| invalid("UART destination range"))?
            .copy_from_slice(source);
        self.offset = self.offset.saturating_add(n);
        Ok(n)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let size = self.link.max_packet_len().min(20);
        if size == 0 {
            return Err(invalid("zero UART MTU"));
        }
        for chunk in data.chunks(size) {
            self.link.send(chunk).await?;
        }
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        self.offset = 0;
        self.link.purge().await
    }
}
