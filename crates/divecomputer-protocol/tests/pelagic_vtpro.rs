//! Deterministic synthetic MOD and INTR cable sessions, not recorded captures.
#![cfg(feature = "pelagic-vtpro")]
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
use divecomputer_core::{
    Result,
    checksum::{NibbleSum, Sum8},
    transport::{ByteStream, Clock},
};
use divecomputer_protocol::pelagic_vtpro::{DownloadOutcome, Model, VtPro, parse};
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
    ai: bool,
    entry: [u8; 8],
    closed: bool,
}
impl Device {
    fn new(ai: bool) -> Self {
        let mut memory = vec![0xff; if ai { 0x20000 } else { 0x8000 }];
        memory[0..16].fill(0);
        memory[8..10].copy_from_slice(&if ai { 0x4151u16 } else { 0x4245 }.to_be_bytes());
        let mut entry = [0; 8];
        if ai {
            memory[11..14].copy_from_slice(&[0x21, 0x43, 0x65]);
            memory[0x110..0x120].fill(0);
            memory[0x112] = 1;
            memory[0x113] = 1;
            entry[4..6].copy_from_slice(&0x20u16.to_le_bytes());
            entry[6..8].copy_from_slice(&0x22u16.to_le_bytes());
            memory[0x200..0x230].fill(0x31);
        } else {
            memory[10..13].copy_from_slice(&[0x12, 0x34, 0x56]);
            memory[0x40..0x50].fill(0);
            memory[0x44..0x46].copy_from_slice(&0x240u16.to_le_bytes());
            memory[0x46..0x48].copy_from_slice(&0x240u16.to_le_bytes());
            entry[5] = 0x44;
            entry[6] = 0x60;
            entry[7] = 4;
            memory[0x240..0x248].copy_from_slice(&entry);
            memory[0x440..0x470].fill(0x31);
        }
        Self {
            memory,
            pending: VecDeque::new(),
            ai,
            entry,
            closed: false,
        }
    }
    fn blocks(&mut self, data: &[u8], width: usize, nibble: bool, trailer: bool) {
        self.pending.push_back(0x5a);
        for page in data.chunks_exact(width) {
            self.pending.extend(page);
            self.pending.push_back(if nibble {
                NibbleSum::of(page).value()
            } else {
                Sum8::of(page).value()
            });
        }
        if trailer {
            self.pending.push_back(0x51);
        }
    }
}
impl ByteStream for Device {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        let count = buffer.len().min(5).min(self.pending.len());
        for byte in buffer.iter_mut().take(count) {
            *byte = self.pending.pop_front().unwrap();
        }
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        match data[0] {
            0xaa => {
                assert!(!self.ai);
                self.pending.extend(b"MOD--OK_V2.00");
            }
            0x20 => {
                assert!(self.ai);
                self.pending.extend(b"INTR-OK_V1.11");
            }
            0x88 => self.blocks(&[0; 8], 8, true, false),
            0x72 => {
                let version = b"VTPRO  r10  256K";
                let offset = if data[2] == 0 { 0 } else { 8 };
                self.blocks(&version[offset..offset + 8], 8, true, true);
            }
            0x18 => self.pending.extend([0x5a, 7, 0]),
            0x34 => {
                let first = u16::from_be_bytes([data[1], data[2]]) as usize;
                let last = u16::from_be_bytes([data[3], data[4]]) as usize;
                assert!(last >= first && last - first < 4);
                let bytes = self.memory[first * 16..(last + 1) * 16].to_vec();
                self.blocks(&bytes, 16, false, false);
            }
            0x52 => {
                assert_eq!(data, &[0x52, 1, 1, 0]);
                let entry = self.entry;
                self.blocks(&entry, 8, true, false);
            }
            0x6a => {
                assert_eq!(data, &[0x6a, 5, 0xa5, 0]);
                self.pending.extend([0x5a, 0x51]);
                self.closed = true;
            }
            _ => panic!("unexpected VT command"),
        }
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        assert!(self.pending.is_empty());
        Ok(())
    }
}
#[test]
fn mod_and_intr_downloads_use_correct_page_order_and_cleanup() {
    for ai in [false, true] {
        run(async {
            let mut session = VtPro::connect(Device::new(ai), Timer, ai.then_some(Model::Ai500))
                .await
                .unwrap();
            let identity = session.identify(true).await.unwrap();
            assert_eq!(identity.serial, 123_456);
            assert_eq!(identity.model, if ai { Model::Ai500 } else { Model::VtPro });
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
            assert_eq!(dives.len(), 1);
            assert_eq!(&dives[0].data()[8..], &[0x31; 48]);
            let mut count = 0;
            session
                .download(
                    Some(dives[0].fingerprint()),
                    || false,
                    |_| {
                        count += 1;
                        ControlFlow::Continue(())
                    },
                )
                .await
                .unwrap();
            assert_eq!(count, 0);
            assert_eq!(
                session
                    .download(None, || true, |_| panic!("cancelled callback"))
                    .await
                    .unwrap(),
                DownloadOutcome::Cancelled
            );
            assert!(session.close().await.unwrap().closed);
        });
    }
}
fn record() -> Vec<u8> {
    let mut data = vec![0; 64];
    data[0] = 0x30;
    data[1] = 0x82;
    data[3] = 0x12;
    data[4] = 0x60;
    data[0x22] = 0x40;
    data[0x23] = 0x80;
    data[43] = 20;
    data[46] = 68;
    data[51] = 21;
    data
}
#[test]
fn parser_reconstructs_calendar_and_minute_sample_times() {
    let data = record();
    let dive = parse(&data, Model::VtPro).unwrap();
    assert_eq!(dive.start.unwrap().year(), 2024);
    assert_eq!(dive.start.unwrap().hour(), 14);
    assert_eq!(dive.samples[0].time, Duration::from_secs(2));
    assert!((dive.samples[0].temperature.unwrap().celsius() - 20.0).abs() < 1e-9);
    for length in 0..56 {
        assert!(parse(&data[..length], Model::VtPro).is_err());
    }
    let mut malformed = data.clone();
    malformed[40] = 0x6a;
    assert!(parse(&malformed, Model::VtPro).is_err());
}
#[test]
fn depth_sampling_distributes_minute_and_rejects_jump() {
    let mut data = record();
    data[0x27] = 0x40;
    let sample = data[40..48].to_vec();
    data.splice(48..48, sample);
    let dive = parse(&data, Model::VtPro).unwrap();
    assert_eq!(dive.samples[0].time, Duration::from_secs(30));
    assert_eq!(dive.samples[1].time, Duration::from_secs(60));
    data[48] = 2;
    assert!(parse(&data, Model::VtPro).is_err());
}
