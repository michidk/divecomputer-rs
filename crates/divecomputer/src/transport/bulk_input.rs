//! Bounded packet-aligned USB input with retained tails and a total deadline.
use crate::{
    Error, Result,
    transport::{BulkTransfer, MonotonicClock},
};
use core::time::Duration;
fn malformed() -> Error {
    crate::error::invalid("USB bulk input bounds")
}
pub(crate) struct BulkInput {
    packet_size: usize,
    pending: Vec<u8>,
    offset: usize,
}
impl BulkInput {
    pub(crate) fn new(packet_size: usize) -> Result<Self> {
        if !(1..=1024).contains(&packet_size) {
            return Err(malformed());
        }
        Ok(Self {
            packet_size,
            pending: Vec::new(),
            offset: 0,
        })
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.offset == self.pending.len()
    }
    pub(crate) async fn exact(
        &mut self,
        link: &mut impl BulkTransfer,
        clock: &impl MonotonicClock,
        count: usize,
        deadline: Duration,
    ) -> Result<Vec<u8>> {
        let mut data = Vec::with_capacity(count);
        let mut empty = 0u8;
        while data.len() < count {
            let wait = deadline.saturating_sub(clock.now()?);
            if wait.is_zero() {
                return Err(Error::Timeout);
            }
            let tail = self.pending.get(self.offset..).ok_or_else(malformed)?;
            if tail.is_empty() {
                self.pending = vec![0; self.packet_size];
                let size = link.read_bulk(&mut self.pending, wait).await?;
                if size > self.pending.len() {
                    return Err(malformed());
                }
                self.pending.truncate(size);
                self.offset = 0;
                if size == 0 {
                    empty = empty.checked_add(1).ok_or_else(malformed)?;
                    if empty > 32 {
                        return Err(malformed());
                    }
                }
                continue;
            }
            let size = tail.len().min(count.saturating_sub(data.len()));
            data.extend_from_slice(tail.get(..size).ok_or_else(malformed)?);
            self.offset = self.offset.checked_add(size).ok_or_else(malformed)?;
        }
        Ok(data)
    }
}
