//! Synthetic Tecdiving command replay and big-endian records, not device captures.
#![cfg(feature = "tecdiving-divecomputereu")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{
    Error, Result,
    frame::encode_xmodem32,
    transport::{ByteStream, Clock},
};
use divecomputer_protocol::tecdiving_divecomputereu::{Session, parse};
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
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
struct Link {
    input: VecDeque<u8>,
    commands: VecDeque<Vec<u8>>,
}
impl ByteStream for Link {
    async fn read(&mut self, out: &mut [u8], _: Duration) -> Result<usize> {
        let count = out.len().min(self.input.len()).min(11);
        if count == 0 {
            return Err(Error::Timeout);
        }
        for slot in out.iter_mut().take(count) {
            *slot = self.input.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        assert_eq!(Some(bytes.to_vec()), self.commands.pop_front());
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
fn record() -> Vec<u8> {
    let mut data = vec![0; 108];
    data[2..8].copy_from_slice(&[26, 11, 29, 12, 30, 15]);
    data[0x24..0x28].copy_from_slice(&1u32.to_be_bytes());
    data[0x2f] = 10;
    data[0x17..0x19].copy_from_slice(&2u16.to_be_bytes());
    data[0x1b..0x1d].copy_from_slice(&1234u16.to_be_bytes());
    data[0x1d..0x1f].copy_from_slice(&234u16.to_be_bytes());
    data[100..108].copy_from_slice(&[0xfe, 13, 0, 123, 12, 0, 0, 0]);
    data
}
#[test]
fn fractional_depths_signed_temperature_and_truncation() -> Result<()> {
    let raw = record();
    let dive = parse(&raw)?;
    assert_eq!(
        dive.start,
        Some(jiff::civil::date(2026, 11, 29).at(12, 30, 15, 0))
    );
    assert!((dive.avg_depth.ok_or(Error::Disconnected)?.metres() - 12.34).abs() < 1e-9);
    assert!((dive.max_depth.ok_or(Error::Disconnected)?.metres() - 23.4).abs() < 1e-9);
    assert!(
        (dive.samples[0]
            .temperature
            .ok_or(Error::Disconnected)?
            .celsius()
            + 2.0)
            .abs()
            < 1e-9
    );
    for end in 0..raw.len() {
        assert!(parse(&raw[..end]).is_err());
    }
    Ok(())
}
#[test]
fn download_summary_validation_and_incremental_stop() -> Result<()> {
    run(async {
        let raw = record();
        let mut identity = vec![0; 56];
        identity[0x22..0x24].copy_from_slice(&0x1234u16.to_be_bytes());
        identity[0x26..0x28].copy_from_slice(&0x5678u16.to_be_bytes());
        let mut list = 1u16.to_be_bytes().to_vec();
        list.extend(&raw[..7]);
        let mut input = encode_xmodem32(0x56, &identity, 56)?;
        input.extend(encode_xmodem32(0x57, &list, 9)?);
        input.extend(encode_xmodem32(0x51, &raw[..100], 100)?);
        input.extend(encode_xmodem32(0x52, &raw[100..], 8)?);
        let commands = VecDeque::from([
            encode_xmodem32(0x53, &[], 2)?,
            encode_xmodem32(0x57, &[], 2)?,
            encode_xmodem32(0x58, &[0, 1], 2)?,
            encode_xmodem32(0x59, &[], 2)?,
        ]);
        let mut session = Session::connect(
            Link {
                input: input.into(),
                commands,
            },
            Timer,
            10,
        )
        .await?;
        assert_eq!(session.serial(), 0x1234_5678);
        let mut records = vec![];
        session
            .download(None, |raw| {
                records.push(raw);
                ControlFlow::Continue(())
            })
            .await?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].data(), raw);
        assert_eq!(session.close().await?.commands.len(), 0);
        let mut input = encode_xmodem32(0x56, &identity, 56)?;
        input.extend(encode_xmodem32(0x57, &list, 9)?);
        let commands = VecDeque::from([
            encode_xmodem32(0x53, &[], 2)?,
            encode_xmodem32(0x57, &[], 2)?,
            encode_xmodem32(0x59, &[], 2)?,
        ]);
        let mut session = Session::connect(
            Link {
                input: input.into(),
                commands,
            },
            Timer,
            10,
        )
        .await?;
        let mut calls = 0;
        session
            .download(Some(&raw[..7]), |_| {
                calls += 1;
                ControlFlow::Continue(())
            })
            .await?;
        assert_eq!(calls, 0);
        assert_eq!(session.close().await?.commands.len(), 0);
        Ok(())
    })
}
