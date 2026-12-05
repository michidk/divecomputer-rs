//! Synthetic BOT wrappers and SCSI data, not captures.
use super::*;
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use divecomputer_core::transport::Clock;
use std::collections::VecDeque;
#[derive(Default)]
struct Link {
    input: VecDeque<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    wait: bool,
}
impl Link {
    fn response(&mut self, tag: u32, data: &[u8]) {
        let mut bytes = data.to_vec();
        bytes.extend([0x55, 0x53, 0x42, 0x53]);
        bytes.extend(tag.to_le_bytes());
        bytes.extend([0; 5]);
        self.input.extend(bytes.chunks(64).map(<[u8]>::to_vec));
    }
}
impl BulkTransfer for Link {
    async fn read_bulk(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        let bytes = self.input.pop_front().ok_or(Error::Timeout)?;
        buffer
            .get_mut(..bytes.len())
            .ok_or_else(invalid)?
            .copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}
impl BulkWrite for Link {
    fn write_bulk(&mut self, data: &[u8], _: Duration) -> impl Future<Output = Result<()>> {
        self.writes.push(data.to_vec());
        core::future::ready(Ok(()))
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
impl MonotonicClock for Timer {
    fn now(&self) -> Result<Duration> {
        Ok(Duration::ZERO)
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("synthetic replay blocked"),
    }
}
fn opened() -> Result<ScsiDisk<Link, Timer>> {
    let mut link = Link::default();
    link.response(1, &[0, 0, 0x0f, 0xff, 0, 0, 2, 0]);
    run(ScsiDisk::open(link, Timer, 0, 64))
}
#[test]
fn capacity_and_read_commands_follow_the_wire_layout() -> Result<()> {
    let mut disk = opened()?;
    assert_eq!(disk.sector_count(), 4096);
    assert_eq!(disk.sector_size(), 512);
    disk.link.response(2, &[0x42; 512]);
    assert_eq!(run(disk.read_sector(0x800))?, vec![0x42; 512]);
    let cbw = disk.link.writes.get(1).ok_or_else(invalid)?;
    assert_eq!(cbw.len(), 31);
    assert_eq!(
        cbw.get(..15),
        Some([0x55, 0x53, 0x42, 0x43, 2, 0, 0, 0, 0, 2, 0, 0, 0x80, 0, 10].as_slice())
    );
    assert_eq!(
        cbw.get(15..25),
        Some([0x28, 0, 0, 0, 8, 0, 0, 0, 1, 0].as_slice())
    );
    let writes = disk.link.writes.len();
    assert!(run(disk.read_sector(4096)).is_err());
    assert_eq!(disk.into_inner().writes.len(), writes);
    Ok(())
}
#[test]
fn every_capacity_response_split_and_zero_length_packet_is_supported() -> Result<()> {
    let mut all = Link::default();
    all.response(1, &[0, 0, 0, 7, 0, 0, 2, 0]);
    let stream = all.input.into_iter().flatten().collect::<Vec<_>>();
    for split in 1..stream.len() {
        let mut link = Link::default();
        link.input
            .push_back(stream.get(..split).ok_or_else(invalid)?.to_vec());
        link.input.push_back(Vec::new());
        link.input
            .push_back(stream.get(split..).ok_or_else(invalid)?.to_vec());
        let disk = run(ScsiDisk::open(link, Timer, 0, 64))?;
        assert_eq!(disk.sector_count(), 8);
    }
    Ok(())
}
#[test]
fn wrong_signature_tag_residue_status_and_surplus_bytes_poison_the_disk() -> Result<()> {
    for (offset, byte) in [
        (0usize, 0),
        (4, 9),
        (8, 1),
        (12, 1),
        (12, 2),
        (12, 3),
        (13, 9),
    ] {
        let mut disk = opened()?;
        disk.link
            .input
            .extend(core::iter::repeat_with(|| vec![0; 64]).take(8));
        let mut csw = vec![0x55, 0x53, 0x42, 0x53, 2, 0, 0, 0, 0, 0, 0, 0, 0];
        if offset == 13 {
            csw.push(byte);
        } else {
            *csw.get_mut(offset).ok_or_else(invalid)? = byte;
        }
        disk.link.input.push_back(csw);
        assert!(run(disk.read_sector(0)).is_err());
        assert!(!disk.ready);
        let writes = disk.link.writes.len();
        assert!(run(disk.read_sector(0)).is_err());
        assert_eq!(disk.link.writes.len(), writes);
    }
    Ok(())
}
#[test]
fn capacity_extensions_bad_sector_sizes_and_invalid_lun_are_rejected() {
    for capacity in [
        [255, 255, 255, 255, 0, 0, 2, 0],
        [0, 0, 0, 1, 0, 0, 0, 0],
        [0, 0, 0, 1, 0, 0, 3, 0],
    ] {
        let mut link = Link::default();
        link.response(1, &capacity);
        assert!(run(ScsiDisk::open(link, Timer, 0, 64)).is_err());
    }
    let mut link = Link::default();
    assert!(run(ScsiDisk::open(&mut link, Timer, 16, 64)).is_err());
    assert_eq!(link.writes.len(), 0);
}
#[test]
fn canceled_bulk_receive_requires_reconnection() -> Result<()> {
    let mut disk = opened()?;
    disk.link.wait = true;
    let mut future = Box::pin(disk.read_sector(0));
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(future);
    disk.link.wait = false;
    assert!(run(disk.read_sector(0)).is_err());
    assert_eq!(disk.link.writes.len(), 2);
    Ok(())
}
#[test]
fn data_and_status_use_separate_usb_phases() -> Result<()> {
    let mut link = Link::default();
    link.input.push_back(vec![0, 0, 0, 7, 0, 0, 2, 0]);
    link.input
        .push_back(vec![0x55, 0x53, 0x42, 0x53, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
    let mut disk = run(ScsiDisk::open(link, Timer, 0, 64))?;
    disk.link
        .input
        .extend(core::iter::repeat_with(|| vec![0x42; 64]).take(8));
    disk.link.input.push_back(Vec::new());
    disk.link
        .input
        .push_back(vec![0x55, 0x53, 0x42, 0x53, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(run(disk.read_sector(0))?, vec![0x42; 512]);
    Ok(())
}
