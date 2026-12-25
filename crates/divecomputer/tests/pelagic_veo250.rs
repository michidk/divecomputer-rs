//! Synthetic specification-derived serial sessions, not hardware captures.
#![cfg(feature = "pelagic-veo250")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::unused_async_trait_impl
)]
use divecomputer::protocol::pelagic_veo250::{
    DownloadOutcome, Model, Veo250, decode_blocks, parse,
};
use divecomputer::{
    Result,
    checksum::Sum8,
    transport::{ByteStream, Clock},
};
use std::{
    collections::VecDeque,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
fn run<F: Future>(future: F) -> F::Output {
    match pin!(future)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("blocked synthetic replay"),
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
struct Device {
    memory: Vec<u8>,
    pending: VecDeque<u8>,
    writes: Vec<Vec<u8>>,
}
impl Device {
    fn new() -> Self {
        let mut memory = vec![0xff; 0x8000];
        memory[0..16].fill(0);
        memory[8..10].copy_from_slice(&0x424cu16.to_be_bytes());
        memory[11..14].copy_from_slice(&[1, 23, 45]);
        memory[0x40..0x50].fill(0);
        memory[0x44..0x46].copy_from_slice(&0x400u16.to_le_bytes());
        memory[0x46..0x48].copy_from_slice(&0x410u16.to_le_bytes());
        for (address, first, last) in [(0x400, 0x60u16, 0x62u16), (0x408, 0x63, 0x65)] {
            memory[address..address + 8].fill(0);
            memory[address + 4..address + 6].copy_from_slice(&first.to_le_bytes());
            memory[address + 6..address + 8].copy_from_slice(&last.to_le_bytes());
        }
        memory[0x600..0x630].fill(0x11);
        memory[0x630..0x660].fill(0x22);
        Self {
            memory,
            pending: VecDeque::new(),
            writes: vec![],
        }
    }
    fn blocks(&mut self, data: &[u8]) {
        self.pending.push_back(0x5a);
        for page in data.chunks_exact(16) {
            self.pending.extend(page);
            self.pending.push_back(Sum8::of(page).value());
        }
        self.pending.push_back(0xa5);
    }
}
impl ByteStream for Device {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        let count = buffer.len().min(3).min(self.pending.len());
        for byte in buffer.iter_mut().take(count) {
            *byte = self.pending.pop_front().unwrap();
        }
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.writes.push(data.to_vec());
        match data[0] {
            0x55 => self.pending.extend(b"PPS--OK_V2.00"),
            0x90 => self.blocks(b"VEO 250 R10 256K"),
            0x20 => {
                let first = u16::from_le_bytes([data[1], data[2]]) as usize;
                let last = u16::from_le_bytes([data[3], data[4]]) as usize;
                assert!(last >= first && last - first < 4);
                let bytes = self.memory[first * 16..(last + 1) * 16].to_vec();
                self.blocks(&bytes);
            }
            0x98 => {}
            _ => panic!("unexpected command"),
        }
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        assert!(self.pending.is_empty());
        Ok(())
    }
}
#[test]
fn download_newest_first_fingerprint_cancel_and_quit() {
    run(async {
        let mut session = Veo250::connect(Device::new(), Timer).await.unwrap();
        let identity = session.identify().await.unwrap();
        assert_eq!(identity.model, Model::Veo250);
        assert_eq!(identity.serial, 12345);
        let mut dives = vec![];
        assert_eq!(
            session
                .download(
                    None,
                    || false,
                    |dive| {
                        dives.push(dive);
                        ControlFlow::Continue(())
                    }
                )
                .await
                .unwrap(),
            DownloadOutcome::Complete
        );
        assert_eq!(dives.len(), 2);
        assert_eq!(dives[0].data().len(), 56);
        assert_eq!(&dives[0].data()[8..], &[0x22; 48]);
        let mut count = 0;
        session
            .download(
                Some(dives[1].fingerprint()),
                || false,
                |_| {
                    count += 1;
                    ControlFlow::Continue(())
                },
            )
            .await
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            session
                .download(None, || true, |_| panic!("callback after cancellation"))
                .await
                .unwrap(),
            DownloadOutcome::Cancelled
        );
        let device = session.close().await.unwrap();
        assert_eq!(device.writes.last().unwrap(), &[0x98, 0]);
    });
}
#[test]
fn parser_decodes_documented_year_depth_temperature_and_rejects_truncation() {
    let mut data = vec![0; 64];
    data[1] = 12;
    data[2] = 30;
    data[3] = 14;
    data[5] = 0x90;
    data[7] = 0x60;
    data[42] = 30;
    data[47] = 68;
    data[54] = 21;
    let dive = parse(&data, Model::Veo250).unwrap();
    assert_eq!(dive.start.unwrap().year(), 2012);
    assert_eq!(dive.samples[0].time, Duration::from_secs(2));
    assert!((dive.samples[0].depth.unwrap().metres() - 9.144).abs() < 1e-9);
    assert!((dive.samples[0].temperature.unwrap().celsius() - 20.0).abs() < 1e-9);
    for length in 0..56 {
        assert!(parse(&data[..length], Model::Veo250).is_err());
    }
    data[7] = 0;
    assert!(parse(&data, Model::Veo250).is_err());
}
#[test]
fn block_codec_checks_each_page_and_trailer() {
    let page = [0x12; 16];
    let mut reply = vec![0x5a];
    reply.extend(page);
    reply.push(Sum8::of(&page).value());
    reply.push(0xa5);
    assert_eq!(
        decode_blocks(&reply, 16, 1, false, Some(0xa5)).unwrap(),
        page
    );
    reply[17] ^= 1;
    assert!(decode_blocks(&reply, 16, 1, false, Some(0xa5)).is_err());
    reply[17] ^= 1;
    reply[18] = 0;
    assert!(decode_blocks(&reply, 16, 1, false, Some(0xa5)).is_err());
    assert!(decode_blocks(&reply, usize::MAX, 2, false, None).is_err());
}
