//! Synthetic Zeagle serial memory replay and nibble records, not hardware captures.
#![cfg(feature = "zeagle-n2ition3")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{
    Error, Result,
    transport::{ByteStream, SerialControl, SerialSettings},
};
use divecomputer_protocol::zeagle_n2ition3::{Session, decode, encode, extract, parse};
use std::{
    collections::VecDeque,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return v;
        }
    }
}
fn digits(data: &mut [u8], start: usize, values: &[u8]) {
    for (i, value) in values.iter().copied().enumerate() {
        let n = start + i;
        let byte = &mut data[n / 2];
        *byte = if n % 2 == 0 {
            (*byte & 15) | (value << 4)
        } else {
            (*byte & 0xf0) | value
        };
    }
}
fn record() -> Vec<u8> {
    let mut data = vec![0; 35];
    for (start, values) in [
        (1, &[1, 2, 3][..]),
        (5, &[2, 3, 4]),
        (8, &[2, 6]),
        (10, &[11]),
        (11, &[2, 9]),
        (22, &[1, 8, 5]),
        (25, &[1, 2, 0]),
        (28, &[1, 2]),
        (30, &[3, 0]),
        (46, &[2, 1]),
        (44, &[3, 2]),
        (42, &[15, 0]),
    ] {
        digits(&mut data, start, values);
    }
    data[32..35].copy_from_slice(&[0x21, 0x23, 0xff]);
    data
}
fn memory() -> Vec<u8> {
    let mut memory = vec![0xff; 32_768];
    let raw = record();
    memory[0x3fa0..0x3fa0 + raw.len()].copy_from_slice(&raw);
    memory[0x7ec0..0x7ec2].copy_from_slice(&0x3fa0u16.to_le_bytes());
    memory[0x7f3c] = 0;
    memory[0x7f3d] = 0;
    memory[0x7f3e..0x7f40].copy_from_slice(&0x3fc3u16.to_le_bytes());
    memory
}
struct Link {
    memory: Vec<u8>,
    input: VecDeque<u8>,
    reads: usize,
}
impl ByteStream for Link {
    async fn read(&mut self, out: &mut [u8], _: Duration) -> Result<usize> {
        let count = out.len().min(self.input.len()).min(9);
        if count == 0 {
            return Err(Error::Timeout);
        }
        for slot in out.iter_mut().take(count) {
            *slot = self.input.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let payload = decode(bytes)?;
        self.input.extend(bytes);
        let response = if payload == [0x41] {
            vec![0; 8]
        } else {
            assert_eq!(payload.len(), 8);
            assert_eq!(payload[0], 0x4d);
            let address = usize::from(u16::from_le_bytes([payload[1], payload[2]]));
            self.reads += 1;
            let mut data = vec![0];
            data.extend(&self.memory[address..address + 64]);
            data
        };
        self.input.extend(encode(&response)?);
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
impl SerialControl for Link {
    async fn configure(&mut self, s: SerialSettings) -> Result<()> {
        assert_eq!(s.baud_rate(), 4800);
        Ok(())
    }
    async fn set_dtr(&mut self, _: bool) -> Result<()> {
        Ok(())
    }
    async fn set_rts(&mut self, _: bool) -> Result<()> {
        Ok(())
    }
    async fn send_break(&mut self, _: Duration) -> Result<()> {
        Ok(())
    }
}
#[test]
fn shared_parser_uses_zeagle_time_and_gas_layout() -> Result<()> {
    let raw = record();
    let dive = parse(&raw)?;
    assert_eq!(
        dive.start,
        Some(jiff::civil::date(2026, 11, 29).at(12, 30, 0, 0))
    );
    assert_eq!(dive.duration, Some(Duration::from_secs(7200)));
    assert_eq!(dive.samples[0].time, Duration::from_secs(30));
    assert_eq!(dive.gas_mixes.len(), 2);
    assert_eq!(dive.events.len(), 1);
    assert!((dive.min_temperature.ok_or(Error::Disconnected)?.celsius() - 18.5).abs() < 1e-9);
    assert!(parse(&raw[..33]).is_err());
    Ok(())
}
#[test]
fn serial_full_dump_and_fingerprint() -> Result<()> {
    run(async {
        let mut session = Session::open(Link {
            memory: memory(),
            input: VecDeque::new(),
            reads: 0,
        })
        .await?;
        let mut records = vec![];
        session
            .download(None, |raw| {
                records.push(raw);
                ControlFlow::Break(())
            })
            .await?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].data(), record());
        assert_eq!(session.close().reads, 512);
        assert_eq!(extract(&memory(), Some(records[0].fingerprint()))?.len(), 0);
        Ok(())
    })
}
#[test]
fn both_frame_delimiters_and_checksum_are_required() -> Result<()> {
    assert_eq!(encode(&[0x41])?, vec![2, 1, 0, 0x41, 0xbf, 3]);
    let frame = encode(&[0x4d, 0xc0, 0x7e, 0x40, 0, 0, 0, 0])?;
    assert_eq!(frame[11], 0x35);
    for index in [0, 11, 12] {
        let mut bad = frame.clone();
        bad[index] ^= 1;
        assert!(decode(&bad).is_err());
    }
    let mut bad = memory();
    bad[0x7f3c] = 60;
    assert!(extract(&bad, None).is_err());
    Ok(())
}
