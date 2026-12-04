//! Specification-derived synthetic `ReefNet` fixtures, not device captures.
#![cfg(feature = "reefnet-sensus")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{
    Error, Result,
    checksum::CRC_16_IBM_3740,
    transport::{ByteStream, Clock, SerialControl, SerialSettings},
};
use divecomputer_protocol::reefnet_sensus::{Model, ParseOptions, Session, extract, parse};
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
        if let Poll::Ready(out) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return out;
        }
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
struct Link {
    input: VecDeque<u8>,
    expected: VecDeque<Vec<u8>>,
}
impl ByteStream for Link {
    async fn read(&mut self, out: &mut [u8], _: Duration) -> Result<usize> {
        let count = out.len().min(self.input.len()).min(7);
        if count == 0 {
            return Err(Error::Timeout);
        }
        for b in out.iter_mut().take(count) {
            *b = self.input.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert_eq!(Some(data.to_vec()), self.expected.pop_front());
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
impl SerialControl for Link {
    async fn configure(&mut self, s: SerialSettings) -> Result<()> {
        assert!(matches!(s.baud_rate(), 19_200 | 115_200));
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
fn crc(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.extend(CRC_16_IBM_3740.checksum(&bytes).to_le_bytes());
    bytes
}
fn pro_record() -> Vec<u8> {
    let mut data = vec![0; 4];
    data.extend(10u16.to_le_bytes());
    data.extend(900u32.to_le_bytes());
    data.extend((0x8400u16 | 0x0042).to_le_bytes());
    data.extend([0xff; 2]);
    data
}
fn handshake(model: Model) -> Vec<u8> {
    match model {
        Model::Original => {
            let mut data = b"OK11\x10\x0a\x34\x12".to_vec();
            data.extend(1000u32.to_le_bytes());
            data
        }
        Model::Pro => {
            let mut data = vec![2, 1, 0x9a, 10, 0x34, 0x12];
            data.extend(1000u32.to_le_bytes());
            crc(data)
        }
        Model::Ultra => {
            let mut data = vec![1, 3, 0x34, 0x12];
            data.extend(1000u32.to_le_bytes());
            data.resize(24, 0);
            crc(data)
        }
        _ => unreachable!(),
    }
}
#[test]
fn original_cancel_and_shallow_termination() -> Result<()> {
    run(async {
        let input = handshake(Model::Original);
        let link = Link {
            input: input.into(),
            expected: VecDeque::from([vec![0], vec![0]]),
        };
        let session = Session::open(link, Timer, Model::Original).await?;
        let identity = session.identity();
        let link = session.close().await?;
        assert_eq!(link.expected.len(), 0);
        let mut raw = vec![0xff, 10];
        raw.extend(900u32.to_le_bytes());
        raw.push(0xfe);
        for i in 0..17 {
            raw.push(13);
            if i % 6 == 0 {
                raw.push(68);
            }
        }
        let records = extract(&raw, Model::Original)?;
        assert_eq!(records.len(), 1);
        let options = ParseOptions::new(identity, jiff::civil::date(2026, 11, 29).at(12, 0, 0, 0));
        let dive = parse(records[0].data(), &options)?;
        assert_eq!(dive.duration, Some(Duration::from_secs(170)));
        assert_eq!(
            dive.start,
            Some(jiff::civil::date(2026, 11, 29).at(11, 58, 20, 0))
        );
        assert_eq!(dive.samples.len(), 17);
        assert!(parse(&raw[..raw.len() - 1], &options).is_err());
        Ok(())
    })
}
#[test]
fn pro_full_replay_incremental_and_failed_reuse() -> Result<()> {
    run(async {
        let raw = pro_record();
        let mut memory = vec![0xff; 56_320];
        memory[100..100 + raw.len()].copy_from_slice(&raw);
        let mut input = handshake(Model::Pro);
        input.extend(crc(memory));
        let link = Link {
            input: input.into(),
            expected: VecDeque::from([vec![0], vec![0xb4]]),
        };
        let mut session = Session::open(link, Timer, Model::Pro).await?;
        let options = ParseOptions::new(
            session.identity(),
            jiff::civil::date(2026, 11, 29).at(12, 0, 0, 0),
        );
        let mut records = vec![];
        session
            .download(None, |raw| {
                records.push(raw);
                ControlFlow::Continue(())
            })
            .await?;
        assert_eq!(records.len(), 1);
        let dive = parse(records[0].data(), &options)?;
        assert_eq!(dive.samples.len(), 1);
        assert_eq!(dive.duration, Some(Duration::from_secs(10)));
        assert!(
            session
                .download(None, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        assert_eq!(session.close().await?.expected.len(), 0);
        let mut input = handshake(Model::Pro);
        input.extend(crc(vec![0xff; 56_320]));
        let link = Link {
            input: input.into(),
            expected: VecDeque::from([vec![0], vec![0xb4]]),
        };
        let mut session = Session::open(link, Timer, Model::Pro).await?;
        session
            .download(Some(&900u32.to_le_bytes()), |_| ControlFlow::Break(()))
            .await?;
        Ok(())
    })
}
#[test]
fn ultra_prompt_crc_retry_and_record_units() -> Result<()> {
    run(async {
        let mut raw = vec![0; 4];
        raw.extend(900u32.to_le_bytes());
        for value in [10u16, 1111, 15, 1, 29815, 2013] {
            raw.extend(value.to_le_bytes());
        }
        raw.extend([0xff; 4]);
        let mut page = vec![0xff; 512];
        page[0..raw.len()].copy_from_slice(&raw);
        let mut packet = vec![0, 0];
        packet.extend(crc(page));
        let mut corrupt = packet.clone();
        corrupt[515] ^= 1;
        let mut input = handshake(Model::Ultra);
        input.extend([0xa5, 0xa5]);
        input.extend(corrupt);
        input.push(0xa5);
        input.extend(packet);
        input.push(0xa5);
        let mut erased = vec![1, 0];
        erased.extend(crc(vec![0xff; 512]));
        input.extend(erased);
        let link = Link {
            input: input.into(),
            expected: VecDeque::from([vec![0x21], vec![0xb4], vec![0], vec![0xa5]]),
        };
        let mut session = Session::open(link, Timer, Model::Ultra).await?;
        let options = ParseOptions::new(
            session.identity(),
            jiff::civil::date(2026, 11, 29).at(12, 0, 0, 0),
        );
        let mut records = vec![];
        session
            .download(None, |raw| {
                records.push(raw);
                ControlFlow::Break(())
            })
            .await?;
        assert_eq!(records.len(), 1);
        let dive = parse(records[0].data(), &options)?;
        assert_eq!(dive.duration, Some(Duration::from_secs(10)));
        assert_eq!(dive.samples.len(), 1);
        assert!(
            (dive.samples[0]
                .temperature
                .ok_or(Error::Disconnected)?
                .celsius()
                - 25.0)
                .abs()
                < 1e-9
        );
        assert_eq!(session.close().await?.expected.len(), 0);
        for end in 0..raw.len() {
            assert!(parse(&raw[..end], &options).is_err());
        }
        assert!(options.with_water(f64::NAN, 101_325.0).is_err());
        Ok(())
    })
}

fn ultra_record(samples: usize) -> Vec<u8> {
    let mut raw = vec![0; 4];
    raw.extend(900u32.to_le_bytes());
    for value in [10u16, 1111, 15, 1] {
        raw.extend(value.to_le_bytes());
    }
    for _ in 0..samples {
        raw.extend(29815u16.to_le_bytes());
        raw.extend(2013u16.to_le_bytes());
    }
    raw.extend([255; 4]);
    raw
}
fn ultra_packet(page: u16, data: &[u8]) -> Vec<u8> {
    let mut packet = page.to_le_bytes().to_vec();
    packet.extend(crc(data.to_vec()));
    packet
}
#[test]
fn ultra_stops_page_acknowledgments_on_fingerprint_and_callback_break() -> Result<()> {
    run(async {
        let raw = ultra_record(1);
        for known in [false, true] {
            let mut page = vec![255; 512];
            page[100..100 + raw.len()].copy_from_slice(&raw);
            let mut input = handshake(Model::Ultra);
            input.extend([0xa5, 0xa5]);
            input.extend(ultra_packet(0, &page));
            let link = Link {
                input: input.into(),
                expected: VecDeque::from([vec![0x21], vec![0xb4]]),
            };
            let mut session = Session::open(link, Timer, Model::Ultra).await?;
            let fingerprint = 900u32.to_le_bytes();
            let mut count = 0;
            session
                .download(known.then_some(fingerprint.as_slice()), |_| {
                    count += 1;
                    ControlFlow::Break(())
                })
                .await?;
            assert_eq!(count, usize::from(!known));
            assert_eq!(session.close().await?.expected.len(), 0);
        }
        Ok(())
    })
}
#[test]
fn ultra_joins_cross_page_records_before_emitting_and_can_cancel() -> Result<()> {
    run(async {
        let raw = ultra_record(150);
        let mut memory = vec![255; 1024];
        memory[100..100 + raw.len()].copy_from_slice(&raw);
        let mut input = handshake(Model::Ultra);
        input.extend([0xa5, 0xa5]);
        input.extend(ultra_packet(0, &memory[512..]));
        input.push(0xa5);
        input.extend(ultra_packet(1, &memory[..512]));
        let link = Link {
            input: input.into(),
            expected: VecDeque::from([vec![0x21], vec![0xb4], vec![0xa5]]),
        };
        let mut session = Session::open(link, Timer, Model::Ultra).await?;
        let cancelled = core::cell::Cell::new(false);
        let mut received = Vec::new();
        session
            .download_with_cancel(
                None,
                || cancelled.get(),
                |record| {
                    received.push(record);
                    cancelled.set(true);
                    ControlFlow::Continue(())
                },
            )
            .await?;
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].data(), raw);
        let link = session.close().await?;
        assert_eq!(link.expected.len(), 0);
        assert_eq!(link.input.len(), 0);
        Ok(())
    })
}
