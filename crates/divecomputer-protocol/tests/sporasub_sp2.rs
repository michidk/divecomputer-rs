//! Synthetic SP2 specification fixtures, not captured device traffic.
#![cfg(feature = "sporasub-sp2")]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp,
    clippy::unused_async_trait_impl
)]
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use divecomputer_core::{
    Error, Result,
    transport::{ByteStream, Clock},
};
use divecomputer_protocol::sporasub_sp2::{Session, extract, packet, parse};
use std::{collections::VecDeque, ops::ControlFlow};

fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return v;
        }
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, duration: Duration) {
        assert_eq!(duration, Duration::from_millis(100));
    }
}
fn record(day: u8) -> Vec<u8> {
    let mut data = vec![0; 36];
    data[..2].copy_from_slice(&1u16.to_le_bytes());
    data[2..10].copy_from_slice(&[day, 11, 26, 30, 20, 10, 15, 1]);
    data[20..22].copy_from_slice(&1234u16.to_le_bytes());
    data[0x1a] = 9;
    let packed = 0x04d2u32 | (0x01c2u32 << 14) | (0x4bu32 << 24);
    data[32..36].copy_from_slice(&packed.to_le_bytes());
    data
}
fn memory() -> Vec<u8> {
    let mut mem = vec![0; 65536];
    mem[2..4].copy_from_slice(&2u16.to_le_bytes());
    mem[4..6].copy_from_slice(&0xe0u16.to_le_bytes());
    mem[0x60..0x84].copy_from_slice(&record(28));
    mem[0xa0..0xc4].copy_from_slice(&record(29));
    mem
}
#[test]
fn framing_vectors_and_corruption() {
    assert_eq!(
        packet::encode(0x10, &[]).unwrap(),
        [0xa0, 0xa2, 0, 1, 0x10, 0, 0x10, 0xb0, 0xb3]
    );
    assert_eq!(
        packet::encode(0x12, &[0x60, 0, 0x80]).unwrap(),
        [0xa0, 0xa2, 0, 4, 0x12, 0x60, 0, 0x80, 0, 0xf2, 0xb0, 0xb3]
    );
    let frame = packet::encode(0x13, &[1, 2, 3]).unwrap();
    assert_eq!(packet::decode(&frame, 0x13, 3).unwrap(), [1, 2, 3]);
    for i in 0..frame.len() {
        let mut bad = frame.clone();
        bad[i] ^= 1;
        assert!(packet::decode(&bad, 0x13, 3).is_err());
    }
    assert!(packet::decode(&frame, 0x11, 3).is_err());
    assert!(packet::decode(&frame, 0x13, 2).is_err());
}
#[test]
fn parser_retains_heart_rate_and_omits_disputed_header_temperatures() {
    let parsed = parse(&record(29)).unwrap();
    assert_eq!(
        parsed.dive.start.unwrap().to_string(),
        "2026-11-29T10:20:30"
    );
    assert_eq!(parsed.dive.duration.unwrap().as_secs(), 75);
    assert_eq!(parsed.dive.samples[0].time.as_secs(), 2);
    assert_eq!(parsed.dive.samples[0].depth.unwrap().metres(), 12.34);
    assert_eq!(parsed.dive.samples[0].temperature.unwrap().celsius(), 25.0);
    assert_eq!(parsed.heart_rates[0].beats_per_minute, 75);
    assert_eq!(
        parsed.dive.samples[0]
            .heart_rate
            .map(divecomputer_core::units::HeartRate::beats_per_minute),
        Some(75)
    );
    let mut missing = record(29);
    missing[35] = 0;
    assert!(
        parse(&missing).unwrap().dive.samples[0]
            .heart_rate
            .is_none()
    );
    assert!(parsed.dive.min_temperature.is_none());
    for length in 0..36 {
        assert!(parse(&record(29)[..length]).is_err());
    }
    let mut bad = record(29);
    bad[3] = 13;
    assert!(parse(&bad).is_err());
    bad = record(29);
    bad[8] = 60;
    assert!(parse(&bad).is_err());
}
#[test]
fn memory_alignment_newest_first_and_fingerprint() {
    let mut mem = memory();
    let dives = extract(&mem, None).unwrap();
    assert_eq!(dives.len(), 2);
    assert_eq!(dives[0].data(), record(29));
    assert_eq!(
        extract(&mem, Some(dives[0].fingerprint())).unwrap().len(),
        0
    );
    assert_eq!(
        extract(&mem, Some(dives[1].fingerprint())).unwrap().len(),
        1
    );
    // The final end pointer may identify the unpadded first-free byte.
    mem[4..6].copy_from_slice(&0xc4u16.to_le_bytes());
    assert_eq!(extract(&mem, None).unwrap().len(), 2);
    mem[4..6].copy_from_slice(&0xc3u16.to_le_bytes());
    assert!(extract(&mem, None).is_err());
    mem[4..6].copy_from_slice(&0u16.to_le_bytes());
    assert!(extract(&mem, None).is_err());
}
struct Device {
    memory: Vec<u8>,
    pending: VecDeque<u8>,
    reads: usize,
    corrupt: usize,
    bad_version: bool,
}
impl Device {
    fn new() -> Self {
        Self {
            memory: memory(),
            pending: VecDeque::new(),
            reads: 0,
            corrupt: 0,
            bad_version: false,
        }
    }
}
impl ByteStream for Device {
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        Ok(())
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert!(self.pending.is_empty());
        let command = data[4];
        let payload = packet::decode(data, command, data.len() - 9)?;
        let mut response = match command {
            0x10 => {
                let mut p = vec![0; 23];
                p[1..3].copy_from_slice(&42u16.to_be_bytes());
                packet::encode(0x11, &p)?
            }
            0x12 => {
                self.reads += 1;
                let address = usize::from(u16::from_le_bytes([payload[0], payload[1]]));
                assert_eq!(payload[2], 128);
                packet::encode(0x13, &self.memory[address..address + 128])?
            }
            0x39 => packet::encode(0x3a, &[0])?,
            _ => return Err(Error::Unsupported("test command")),
        };
        if (command == 0x10 && self.bad_version) || (command == 0x12 && self.corrupt > 0) {
            response[0] = 0;
            self.corrupt = self.corrupt.saturating_sub(1);
        }
        self.pending.extend(response);
        Ok(())
    }
    async fn read(&mut self, buf: &mut [u8], _: Duration) -> Result<usize> {
        let n = buf.len().min(7).min(self.pending.len());
        for b in &mut buf[..n] {
            *b = self.pending.pop_front().unwrap();
        }
        Ok(n)
    }
}
#[test]
fn full_replay_retries_and_callback_stop() {
    let mut device = Device::new();
    device.corrupt = 1;
    let mut session = Session::configured(device, Timer);
    assert_eq!(run(session.identify()).unwrap().serial, 42);
    let mut records = vec![];
    run(session.download(None, |raw| {
        records.push(raw);
        ControlFlow::Break(())
    }))
    .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].data(), record(29));
    assert_eq!(session.close().reads, 513);
}
#[test]
fn malformed_initial_version_is_not_retried_and_poisons_session() {
    let mut device = Device::new();
    device.bad_version = true;
    let mut session = Session::configured(device, Timer);
    assert!(run(session.identify()).is_err());
    assert!(run(session.identify()).is_err());
    assert!(run(session.download(None, |_| ControlFlow::Continue(()))).is_err());
    assert_eq!(session.close().reads, 0);
}
