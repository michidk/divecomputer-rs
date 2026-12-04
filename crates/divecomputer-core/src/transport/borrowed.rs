//! Borrowed adapters let hosts retain ownership for cleanup after session errors.
use super::{ByteStream, PacketLink, SerialControl, SerialSettings};
use crate::Result;
use alloc::vec::Vec;
use core::time::Duration;

impl<T: ByteStream + ?Sized> ByteStream for &mut T {
    async fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        (**self).read(buf, timeout).await
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        (**self).write(data).await
    }
    async fn purge(&mut self) -> Result<()> {
        (**self).purge().await
    }
}
impl<T: SerialControl + ?Sized> SerialControl for &mut T {
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        (**self).configure(settings).await
    }
    async fn set_dtr(&mut self, level: bool) -> Result<()> {
        (**self).set_dtr(level).await
    }
    async fn set_rts(&mut self, level: bool) -> Result<()> {
        (**self).set_rts(level).await
    }
    async fn send_break(&mut self, duration: Duration) -> Result<()> {
        (**self).send_break(duration).await
    }
}
impl<T: PacketLink + ?Sized> PacketLink for &mut T {
    fn max_packet_len(&self) -> usize {
        (**self).max_packet_len()
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        (**self).send(packet).await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        (**self).receive(timeout).await
    }
    async fn purge(&mut self) -> Result<()> {
        (**self).purge().await
    }
}
