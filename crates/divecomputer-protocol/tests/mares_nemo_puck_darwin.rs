//! Synthetic specification vectors; no hardware capture or compatibility claim.
#![cfg(feature = "mares-nemo-puck-darwin")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]
// Synthetic transports complete immediately while exercising async trait callers.
#![allow(clippy::unused_async_trait_impl)]
use core::{
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context as TaskContext, Poll, Waker},
    time::Duration,
};
use divecomputer_core::{
    Error, Result,
    checksum::Sum8,
    transport::{ByteStream, Clock},
};
use divecomputer_protocol::mares_nemo_puck_darwin::{
    Context, Session, Variant, decode_push, decode_response, extract, parse, read_command,
};
use std::{collections::VecDeque, fmt::Write};
fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = TaskContext::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
fn response(data: &[u8]) -> Vec<u8> {
    let mut digits = String::new();
    for b in data {
        let _ = write!(digits, "{b:02X}");
    }
    format!("<{digits}{:02X}>", Sum8::of(digits.as_bytes()).value()).into_bytes()
}
struct Memory {
    image: Vec<u8>,
    pending: VecDeque<u8>,
    next: usize,
}
impl ByteStream for Memory {
    async fn read(&mut self, buf: &mut [u8], _: Duration) -> Result<usize> {
        let count = buf.len().min(self.pending.len()).min(7);
        for output in buf.iter_mut().take(count) {
            *output = self.pending.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert_eq!(
            data,
            read_command(
                u16::try_from(self.next).map_err(|_| Error::Unsupported("test address"))?,
                32
            )?
        );
        self.pending
            .extend(response(&self.image[self.next..self.next + 32]));
        self.next += 32;
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        Ok(())
    }
}
fn record() -> Vec<u8> {
    let mut r = vec![0; 57];
    r[..2].copy_from_slice(&57u16.to_le_bytes());
    r[2..4].copy_from_slice(&123u16.to_le_bytes());
    let q = r.len();
    r[q - 8..q - 3].copy_from_slice(&[24, 4, 5, 12, 30]);
    r[q - 3..q - 1].copy_from_slice(&1u16.to_le_bytes());
    r[q - 10..q - 8].copy_from_slice(&123u16.to_le_bytes());
    r[q - 11] = 18;
    r
}
fn memory_image() -> Vec<u8> {
    let mut image = vec![255; 0x4000];
    image[1] = 7;
    let r = record();
    let cursor = 0x70 + r.len();
    image[0x6b..0x6d].copy_from_slice(&u16::try_from(cursor).unwrap_or_default().to_le_bytes());
    image[0x70..cursor].copy_from_slice(&r);
    image
}
#[test]
fn ascii_vectors_and_rejection() -> Result<()> {
    assert_eq!(read_command(0x100, 32)?, b"<5100012089>");
    assert_eq!(read_command(0xb30, 32)?, b"<51300B209D>");
    let data: Vec<u8> = (0..32).collect();
    let frame = response(&data);
    assert_eq!(frame.len(), 68);
    assert_eq!(decode_response(&frame, 32)?, data);
    let mut bad = frame;
    bad[3] = b'G';
    assert!(decode_response(&bad, 32).is_err());
    assert!(decode_response(b"<0060>", 1).is_ok());
    assert!(read_command(0, 0).is_err());
    Ok(())
}
#[test]
fn redundant_copy_rules() -> Result<()> {
    let mut packet = vec![1; 66];
    packet[32] = 32;
    packet[65] = 32;
    assert_eq!(decode_push(&packet)?, [1; 32]);
    packet[0] = 2;
    assert_eq!(decode_push(&packet)?, [1; 32]);
    packet[32] = 33;
    assert!(decode_push(&packet).is_err());
    packet[65] = 0;
    assert_eq!(decode_push(&packet)?[0], 2);
    assert!(decode_push(&packet[..65]).is_err());
    Ok(())
}
#[test]
fn full_ascii_download_and_fingerprint() -> Result<()> {
    let image = memory_image();
    let mut session = Session::new(
        Memory {
            image,
            pending: VecDeque::new(),
            next: 0,
        },
        Timer,
        Variant::Puck,
    );
    let mut records = Vec::new();
    run(session.download(
        None,
        || false,
        |r| {
            records.push(r);
            ControlFlow::Continue(())
        },
    ))?;
    assert_eq!(records.len(), 1);
    let dive = parse(records[0].data(), Context::new(Variant::Puck, 7))?;
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(
        dive.samples[0]
            .depth
            .map(divecomputer_core::units::Depth::metres),
        Some(12.3)
    );
    assert_eq!(dive.duration, Some(Duration::from_secs(20)));
    assert_eq!(session.close().0.next, 0x4000);
    assert_eq!(
        extract(
            &memory_image(),
            Context::new(Variant::Puck, 7),
            Some(records[0].fingerprint())
        )?,
        Vec::<divecomputer_core::dive::RawDive>::new()
    );
    Ok(())
}
#[test]
fn wrapped_ring_and_malformed_parser() -> Result<()> {
    let mut bytes = memory_image();
    let r = record();
    let cursor = 0x80usize;
    let split = cursor - 0x70;
    bytes[0x70..0x70 + r.len()].fill(255);
    bytes[0x4000 - (r.len() - split)..].copy_from_slice(&r[..r.len() - split]);
    bytes[0x70..cursor].copy_from_slice(&r[r.len() - split..]);
    bytes[0x6b..0x6d].copy_from_slice(&0x80u16.to_le_bytes());
    let records = extract(&bytes, Context::new(Variant::Puck, 7), None)?;
    assert_eq!(records.len(), 1);
    for end in 0..r.len() {
        assert!(parse(&r[..end], Context::new(Variant::Puck, 7)).is_err());
    }
    let mut bad = r;
    let n = bad.len();
    bad[n - 7] = 13;
    assert!(parse(&bad, Context::new(Variant::Puck, 7)).is_err());
    Ok(())
}
#[test]
fn cancellation_poisoning() -> Result<()> {
    let mut session = Session::new(
        Memory {
            image: memory_image(),
            pending: VecDeque::new(),
            next: 0,
        },
        Timer,
        Variant::Puck,
    );
    assert!(run(session.dump(|| true))?.is_none());
    assert!(run(session.dump(|| false)).is_err());
    Ok(())
}
#[test]
fn darwin_big_endian_header_little_endian_sample() -> Result<()> {
    let mut data = vec![0; 54];
    data[..2].copy_from_slice(&2024u16.to_be_bytes());
    data[2..6].copy_from_slice(&[4, 5, 12, 30]);
    data[6..8].copy_from_slice(&1u16.to_be_bytes());
    data[8..10].copy_from_slice(&100u16.to_be_bytes());
    data[52..54].copy_from_slice(&100u16.to_le_bytes());
    let dive = parse(&data, Context::new(Variant::Darwin, 0))?;
    assert_eq!(
        dive.samples[0]
            .depth
            .map(divecomputer_core::units::Depth::metres),
        Some(10.0)
    );
    data[6..8].copy_from_slice(&2u16.to_be_bytes());
    assert!(parse(&data, Context::new(Variant::Darwin, 0)).is_err());
    Ok(())
}
struct Pushed(VecDeque<u8>);
impl ByteStream for Pushed {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        let count = buffer.len().min(self.0.len()).min(13);
        for output in buffer.iter_mut().take(count) {
            *output = self.0.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, _: &[u8]) -> Result<()> {
        Err(Error::Unsupported("push has no commands"))
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
#[test]
fn nemo_full_push_replay() -> Result<()> {
    let mut image = memory_image();
    image[1] = 0;
    let mut wire = vec![0xee; 20];
    for chunk in image.chunks_exact(32) {
        wire.extend_from_slice(chunk);
        wire.push(Sum8::of(chunk).value());
        wire.extend_from_slice(chunk);
        wire.push(Sum8::of(chunk).value());
    }
    let mut session = Session::new(Pushed(wire.into()), Timer, Variant::Nemo);
    let (context, received) = run(session.dump(|| false))?.ok_or(Error::Disconnected)?;
    assert_eq!(context.model, 0);
    assert_eq!(received, image);
    assert!(session.close().0.0.is_empty());
    assert_eq!(extract(&received, context, None)?.len(), 1);
    Ok(())
}
