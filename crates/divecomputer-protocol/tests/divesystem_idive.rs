//! Deterministic specification-derived synthetic fixtures, not device captures.
#![allow(clippy::unwrap_used, clippy::unused_async_trait_impl)]
#![cfg(feature = "divesystem-idive")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]
use core::{
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use divecomputer_core::{
    Error, Result,
    checksum::CRC_16_IBM_3740,
    dive::{DiveMode, EventKind},
    transport::{ByteStream, Clock, PacketLink},
};
use divecomputer_protocol::divesystem_idive::{CommandSet, Session, UartLink, packet, parse};
use std::{cell::RefCell, collections::VecDeque};

fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}
fn frame(payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x55, u8::try_from(payload.len()).unwrap()];
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&CRC_16_IBM_3740.checksum(&bytes).to_be_bytes());
    bytes
}
fn response(cmd: u8, data: &[u8]) -> Vec<u8> {
    frame(&[&[cmd], data, &[6]].concat())
}
fn nak(cmd: u8, code: u8) -> Vec<u8> {
    frame(&[cmd, code, 0x15])
}
type Exchange = (Vec<u8>, Vec<u8>);
fn exchange(request: &[u8], answer: &[u8]) -> Exchange {
    (frame(request), response(request[0], answer))
}
struct Replay {
    script: VecDeque<Exchange>,
    input: VecDeque<u8>,
    purges: usize,
}
impl Replay {
    fn new(script: Vec<Exchange>) -> Self {
        Self {
            script: script.into(),
            input: VecDeque::new(),
            purges: 0,
        }
    }
    fn finished(&self) {
        assert!(self.script.is_empty(), "unused commands");
        assert!(self.input.is_empty(), "unread reply bytes");
        assert!(self.purges > 0);
    }
}
impl ByteStream for Replay {
    async fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        assert_eq!(timeout, Duration::from_secs(1));
        let byte = self.input.pop_front().ok_or(Error::Timeout)?;
        *buf.first_mut().ok_or(Error::Disconnected)? = byte;
        Ok(1)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert!(self.input.is_empty());
        let (expected, reply) = self.script.pop_front().ok_or(Error::Disconnected)?;
        assert_eq!(data, expected);
        self.input.extend(reply);
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.purges += 1;
        self.input.clear();
        Ok(())
    }
}
#[derive(Default)]
struct VirtualClock(RefCell<Vec<Duration>>);
impl Clock for VirtualClock {
    async fn sleep(&self, duration: Duration) {
        self.0.borrow_mut().push(duration);
    }
}
fn identity(model: u16, firmware: u32) -> Vec<u8> {
    let mut bytes = [
        model.to_le_bytes().as_slice(),
        firmware.to_le_bytes().as_slice(),
        12345u32.to_le_bytes().as_slice(),
    ]
    .concat();
    if model >= 0x21 {
        bytes.extend_from_slice(&[0xaa; 16]);
    }
    bytes
}
fn header(model: u16, firmware: u32, count: u16, start: u32) -> Vec<u8> {
    let mut bytes = vec![0; if model < 0x21 { 50 } else { 54 }];
    bytes[1..3].copy_from_slice(&count.to_le_bytes());
    bytes[7..11].copy_from_slice(&start.to_le_bytes());
    bytes[11..13].copy_from_slice(&(if model < 0x21 { 1000u16 } else { 10000u16 }).to_le_bytes());
    let offset = if model < 0x21 { 46 } else { 42 };
    bytes[offset..offset + 4].copy_from_slice(&firmware.to_le_bytes());
    if model >= 0x21 {
        bytes[48] = 30;
    }
    bytes
}
fn sample(size: usize, time: u32, oxygen: u8, mode: u8) -> Vec<u8> {
    let mut bytes = vec![0; size];
    bytes[2..6].copy_from_slice(&time.to_le_bytes());
    bytes[6..8].copy_from_slice(&123u16.to_le_bytes());
    bytes[8..10].copy_from_slice(&(-23i16).to_le_bytes());
    bytes[10] = oxygen;
    bytes[18] = mode;
    bytes[19..21].copy_from_slice(&1300u16.to_le_bytes());
    bytes[29..31].copy_from_slice(&42u16.to_le_bytes());
    bytes
}
fn prefix(model: u16, firmware: u32, first: u16, last: u16) -> Vec<Exchange> {
    let cmd = if model < 0x21 { 0x10 } else { 0x11 };
    let range = if model < 0x21 { 0x98 } else { 0x78 };
    vec![
        exchange(&[cmd, 0xed], &identity(model, firmware)),
        exchange(
            &[range, 0x8d],
            &[first.to_le_bytes(), last.to_le_bytes()].concat(),
        ),
    ]
}

#[test]
fn documented_crc_frames_and_fuzz_like_malformed_inputs() -> Result<()> {
    assert_eq!(CRC_16_IBM_3740.checksum(b"123456789"), 0x29b1);
    for (payload, expected) in [
        (&[0x10, 0xed][..], &[0x55, 2, 0x10, 0xed, 0x0c, 0x2e][..]),
        (&[0x11, 0xed], &[0x55, 2, 0x11, 0xed, 0x3f, 0x1f]),
        (&[0x78, 0x8d], &[0x55, 2, 0x78, 0x8d, 0xe2, 0x0b]),
    ] {
        assert_eq!(packet::encode(payload)?, expected);
    }
    let valid = [0x55, 6, 0x78, 1, 0, 12, 0, 6, 0xe4, 0xe9];
    assert_eq!(
        packet::reply(packet::decode(&valid).unwrap(), 0x78, 4)?,
        [1, 0, 12, 0]
    );
    for length in 0..valid.len() {
        assert!(packet::decode(&valid[..length]).is_err());
    }
    for bit in 0..valid.len() * 8 {
        let mut bad = valid;
        bad[bit / 8] ^= 1 << (bit % 8);
        assert!(packet::decode(&bad).is_err());
    }
    for length in 0..=255u8 {
        let input = vec![length; usize::from(length)];
        if length >= 2 {
            assert_eq!(packet::decode(&frame(&input)).unwrap(), input);
        } else {
            assert!(packet::decode(&frame(&input)).is_err());
        }
    }
    let mut trailing = valid.to_vec();
    trailing.push(0);
    assert!(packet::decode(&trailing).is_err());
    assert!(packet::encode(&[]).is_err());
    assert!(packet::encode(&[0; 256]).is_err());
    assert!(packet::reply(&[0x78, 0, 6], 0x79, 1).is_err());
    assert!(packet::reply(&[0x78, 0, 6], 0x78, 2).is_err());
    assert_eq!(
        packet::reply(&[0x78, 0x58, 0x15], 0x78, 4),
        Err(Error::Rejected {
            command: 0x78,
            code: 0x58
        })
    );
    Ok(())
}

#[test]
fn legacy_idive_and_ix3m_replay_and_pure_parser() -> Result<()> {
    run(async {
        for (model, set, size, cmd_h, cmd_s) in [
            (3, CommandSet::IDive, 42, 0xa0, 0xa8),
            (0x21, CommandSet::IX3m, 54, 0x79, 0x7a),
        ] {
            let h = header(model, 30_000_001, 2, 20);
            let first = sample(size, 10, 21, 0);
            let second = sample(size, 20, 32, 0);
            let mut script = prefix(model, 30_000_001, 1, 1);
            script.extend([
                exchange(&[cmd_h, 1, 0], &h),
                exchange(&[cmd_s, 1, 0], &first),
                exchange(&[cmd_s, 2, 0], &second),
            ]);
            let mut session = Session::new(Replay::new(script), VirtualClock::default(), set);
            let id = session.identify().await?;
            let mut received = Vec::new();
            session
                .download(None, |raw| {
                    received.push(raw);
                    ControlFlow::Continue(())
                })
                .await?;
            let (stream, clock) = session.close();
            stream.finished();
            assert_eq!(*clock.0.borrow(), [Duration::from_millis(300)]);
            assert_eq!(received[0].data(), [h, first, second].concat());
            assert_eq!(received[0].fingerprint(), 20u32.to_le_bytes());
            let dive = parse(received[0].data(), &id)?;
            assert_eq!(dive.samples.len(), 2);
            assert_eq!(dive.utc_offset, None);
            assert_eq!(dive.mode, Some(DiveMode::OpenCircuit));
            assert_eq!(dive.gas_mixes.len(), 2);
            assert_eq!(dive.events[1].kind, EventKind::GasSwitch { gas_mix: 1 });
            assert_eq!(
                dive.samples[0]
                    .temperature
                    .map(divecomputer_core::units::Temperature::celsius),
                Some(-2.3)
            );
            assert_eq!(dive.samples[1].time, Duration::from_secs(20));
            assert_eq!(
                dive.surface_pressure
                    .map(divecomputer_core::units::Pressure::bar),
                Some(1.0)
            );
            assert_eq!(dive.samples[0].deco, None);
        }
        Ok(())
    })
}

#[test]
fn apos4_batch_padding_rebreather_pressure_and_clock_fallback() -> Result<()> {
    run(async {
        let h = header(0x90, 40_000_001, 1, 42);
        let mut s = sample(64, 5, 18, 2);
        s[11] = 45;
        s[21..23].copy_from_slice(&30u16.to_le_bytes());
        s[23..25].copy_from_slice(&120u16.to_le_bytes());
        s[25..27].copy_from_slice(&300u16.to_le_bytes());
        s[47] = 3;
        s[49] = 200;
        s[52..54].copy_from_slice(&0x8000u16.to_le_bytes());
        let mut script = prefix(0x90, 40_000_001, 1, 1);
        script.extend([
            exchange(&[0x79, 1, 0], &h),
            exchange(&[0x7a, 1, 0], &[s.clone(), vec![0xff; 128]].concat()),
            (frame(&[0x13, 42, 0, 0, 0, 15, 0xff]), nak(0x13, 0x20)),
            exchange(&[0x13, 42, 0, 0, 0, 15], &[]),
        ]);
        let mut session = Session::new(
            Replay::new(script),
            VirtualClock::default(),
            CommandSet::IX3m,
        );
        let id = session.identify().await?;
        let mut raw = None;
        session
            .download(None, |d| {
                raw = Some(d);
                ControlFlow::Continue(())
            })
            .await?;
        let raw = raw.unwrap();
        assert_eq!(raw.data().len(), 118);
        let dive = parse(raw.data(), &id)?;
        assert_eq!(dive.samples.len(), 1);
        assert_eq!(dive.mode, Some(DiveMode::ClosedCircuit));
        assert_eq!(
            dive.samples[0]
                .setpoint
                .map(divecomputer_core::units::Pressure::bar),
            Some(1.3)
        );
        assert_eq!(dive.samples[0].cns, Some(42.0));
        assert_eq!(dive.samples[0].pressures[0].pressure.bar(), 200.0);
        assert_eq!(dive.utc_offset, Some(0));
        assert_eq!(dive.tanks[0].transmitter, None);
        session.set_clock(42, 15, None).await?;
        session.close().0.finished();
        Ok(())
    })
}

#[test]
fn fingerprint_and_callback_cancel_before_additional_commands() -> Result<()> {
    run(async {
        let known = 99u32.to_le_bytes();
        for fingerprint in [true, false] {
            let h = header(0x21, 30_000_001, 0, 99);
            let mut script = prefix(0x21, 30_000_001, 1, 2);
            script.push(exchange(&[0x79, 2, 0], &h));
            let mut session = Session::new(
                Replay::new(script),
                VirtualClock::default(),
                CommandSet::IX3m,
            );
            session.identify().await?;
            let mut calls = 0;
            session
                .download(
                    if fingerprint {
                        Some(known.as_slice())
                    } else {
                        None
                    },
                    |_| {
                        calls += 1;
                        ControlFlow::Break(())
                    },
                )
                .await?;
            assert_eq!(calls, usize::from(!fingerprint));
            session.close().0.finished();
        }
        Ok(())
    })
}

#[test]
fn retry_busy_crc_timeout_empty_and_unreadable_headers() -> Result<()> {
    run(async {
        let id = identity(0x21, 30_000_001);
        let mut corrupt = response(0x11, &id);
        *corrupt.last_mut().unwrap() ^= 1;
        let script = vec![
            (frame(&[0x11, 0xed]), nak(0x11, 0x60)),
            (frame(&[0x11, 0xed]), corrupt),
            (frame(&[0x11, 0xed]), vec![]),
            exchange(&[0x11, 0xed], &id),
            (frame(&[0x78, 0x8d]), nak(0x78, 0x58)),
        ];
        let mut session = Session::new(
            Replay::new(script),
            VirtualClock::default(),
            CommandSet::IX3m,
        );
        session.identify().await?;
        assert_eq!(session.range().await?, None);
        let (stream, clock) = session.close();
        stream.finished();
        assert_eq!(clock.0.borrow().len(), 4);
        let mut script = prefix(0x21, 30_000_001, 1, 2);
        script.push((frame(&[0x79, 2, 0]), nak(0x79, 0x5f)));
        script.push(exchange(&[0x79, 1, 0], &header(0x21, 30_000_001, 0, 1)));
        let mut session = Session::new(
            Replay::new(script),
            VirtualClock::default(),
            CommandSet::IX3m,
        );
        session.identify().await?;
        let mut count = 0;
        session
            .download(None, |_| {
                count += 1;
                ControlFlow::Continue(())
            })
            .await?;
        assert_eq!(count, 1);
        session.close().0.finished();
        Ok(())
    })
}

#[test]
fn malformed_layouts_firmware_and_samples() -> Result<()> {
    run(async {
        let mut session = Session::new(
            Replay::new(vec![exchange(&[0x11, 0xed], &identity(0x90, 40_000_001))]),
            VirtualClock::default(),
            CommandSet::IX3m,
        );
        let id = session.identify().await?;
        session.close().0.finished();
        let valid = [
            header(0x90, 40_000_001, 2, 1),
            sample(64, 1, 21, 0),
            sample(64, 2, 21, 0),
        ]
        .concat();
        for n in 0..valid.len() {
            assert!(parse(&valid[..n], &id).is_err());
        }
        for (offset, value) in [
            (54 + 10, 101),
            (54 + 18, 8),
            (48, 83),
            (48, 84),
            (54 + 64 + 2, 0),
            (42, 0xff),
        ] {
            let mut bad = valid.clone();
            bad[offset] = value;
            // Setting just the low firmware byte keeps a known major and is legal.
            if offset != 42 {
                assert!(parse(&bad, &id).is_err(), "offset {offset}");
            }
        }
        let mut extra = valid.clone();
        extra.push(0);
        assert!(parse(&extra, &id).is_err());
        let mut bad = valid.clone();
        bad[42..46].copy_from_slice(&50_000_001u32.to_le_bytes());
        assert!(matches!(parse(&bad, &id), Err(Error::Unsupported(_))));
        for (model, fw) in [(0x99, 40_000_001), (0x90, 50_000_001), (0x90, 0)] {
            let mut session = Session::new(
                Replay::new(vec![exchange(&[0x11, 0xed], &identity(model, fw))]),
                VirtualClock::default(),
                CommandSet::IX3m,
            );
            assert!(session.identify().await.is_err());
            assert!(session.range().await.is_err());
            session.close().0.finished();
        }
        Ok(())
    })
}

#[test]
fn recorded_old_firmware_converted_to_64_and_gps_record() -> Result<()> {
    run(async {
        let mut session = Session::new(
            Replay::new(vec![exchange(&[0x11, 0xed], &identity(0x90, 40_000_001))]),
            VirtualClock::default(),
            CommandSet::IX3m,
        );
        let id = session.identify().await?;
        let mut gps = vec![0; 64];
        gps[52..54].copy_from_slice(&1u16.to_le_bytes());
        gps[44..48].copy_from_slice(&(-1_200_000_000i32).to_le_bytes());
        gps[48..52].copy_from_slice(&450_000_000i32.to_le_bytes());
        let h = header(0x90, 30_000_001, 2, 1);
        let data = [h, gps, sample(64, 1, 21, 0)].concat();
        let dive = parse(&data, &id)?;
        assert_eq!(dive.samples.len(), 1);
        assert_eq!(dive.location.unwrap().latitude, 45.0);
        assert_eq!(dive.utc_offset, None);
        Ok(())
    })
}

#[test]
fn malformed_session_responses_and_retry_exhaustion() -> Result<()> {
    run(async {
        for bad in [
            vec![0x55, 1],
            response(0x10, &identity(0x21, 30_000_001)),
            response(0x11, &[0; 25]),
            frame(&[0x11, 0, 0x07]),
            vec![0; 1024],
        ] {
            let mut session = Session::new(
                Replay::new(vec![(frame(&[0x11, 0xed]), bad)]),
                VirtualClock::default(),
                CommandSet::IX3m,
            );
            assert!(session.identify().await.is_err());
            assert!(session.identify().await.is_err());
            session.close().0.finished();
        }
        let script = (0..10)
            .map(|_| (frame(&[0x11, 0xed]), nak(0x11, 0x60)))
            .collect();
        let mut session = Session::new(
            Replay::new(script),
            VirtualClock::default(),
            CommandSet::IX3m,
        );
        assert_eq!(
            session.identify().await,
            Err(Error::Rejected {
                command: 0x11,
                code: 0x60
            })
        );
        let (stream, clock) = session.close();
        stream.finished();
        assert_eq!(clock.0.borrow().len(), 10);
        let mut session = Session::new(
            Replay::new(prefix(0x21, 30_000_001, 2, 1)),
            VirtualClock::default(),
            CommandSet::IX3m,
        );
        session.identify().await?;
        assert!(session.range().await.is_err());
        session.close().0.finished();
        Ok(())
    })
}

struct Packets {
    input: VecDeque<Vec<u8>>,
    output: Vec<Vec<u8>>,
    limit: usize,
}
impl PacketLink for Packets {
    fn max_packet_len(&self) -> usize {
        self.limit
    }
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        assert!(data.len() <= self.limit);
        self.output.push(data.to_vec());
        Ok(())
    }
    async fn receive(&mut self, _timeout: Duration) -> Result<Vec<u8>> {
        self.input.pop_front().ok_or(Error::Timeout)
    }
    async fn purge(&mut self) -> Result<()> {
        self.input.clear();
        Ok(())
    }
}
#[test]
fn uart_fragmentation_and_coalescing() -> Result<()> {
    run(async {
        let mut uart = UartLink::new(Packets {
            input: vec![vec![1, 2, 3, 4], vec![5]].into(),
            output: Vec::new(),
            limit: 64,
        });
        let mut bytes = [0; 3];
        assert_eq!(uart.read(&mut bytes, Duration::ZERO).await?, 3);
        assert_eq!(bytes, [1, 2, 3]);
        assert_eq!(uart.read(&mut bytes, Duration::ZERO).await?, 1);
        assert_eq!(bytes[0], 4);
        assert_eq!(uart.read(&mut bytes, Duration::ZERO).await?, 1);
        assert_eq!(bytes[0], 5);
        uart.write(&[0; 41]).await?;
        assert_eq!(
            uart.into_inner()
                .output
                .iter()
                .map(Vec::len)
                .collect::<Vec<_>>(),
            [20, 20, 1]
        );
        Ok(())
    })
}

#[test]
fn apos4_next_stop_keeps_depth_when_duration_is_unavailable() -> Result<()> {
    run(async {
        use divecomputer_core::{dive::Deco, units::Depth};
        let mut session = Session::new(
            Replay::new(vec![exchange(&[0x11, 0xed], &identity(0x90, 40_000_001))]),
            VirtualClock::default(),
            CommandSet::IX3m,
        );
        let id = session.identify().await?;
        session.close().0.finished();
        for (depth, raw_time, time) in [
            (30u16, u16::MAX, None),
            (30, 0, Some(Duration::ZERO)),
            (30, 120, Some(Duration::from_secs(120))),
            (0, u16::MAX, None),
        ] {
            let mut s = sample(64, 5, 21, 0);
            s[21..23].copy_from_slice(&depth.to_le_bytes());
            s[23..25].copy_from_slice(&raw_time.to_le_bytes());
            let dive = parse(&[header(0x90, 40_000_001, 1, 42), s].concat(), &id)?;
            assert_eq!(
                dive.samples[0].deco,
                (depth != 0).then_some(Deco::Stop {
                    depth: Depth::from_metres(3.0),
                    time
                })
            );
            assert_eq!(dive.samples[0].ceiling, None);
        }
        Ok(())
    })
}

#[test]
fn legacy_next_stop_preserves_depth_without_interpreting_disputed_time() -> Result<()> {
    run(async {
        use divecomputer_core::{dive::Deco, units::Depth};
        for (model, set, size) in [(3, CommandSet::IDive, 42), (0x21, CommandSet::IX3m, 54)] {
            let mut session = Session::new(
                Replay::new(vec![exchange(
                    &[if model < 0x21 { 0x10 } else { 0x11 }, 0xed],
                    &identity(model, 30_000_001),
                )]),
                VirtualClock::default(),
                set,
            );
            let id = session.identify().await?;
            session.close().0.finished();
            for depth in [0u16, 30, 60] {
                for raw_time in [0u16, 120, u16::MAX] {
                    let mut s = sample(size, 5, 21, 0);
                    s[21..23].copy_from_slice(&depth.to_le_bytes());
                    s[23..25].copy_from_slice(&raw_time.to_le_bytes());
                    let dive = parse(&[header(model, 30_000_001, 1, 42), s].concat(), &id)?;
                    assert_eq!(
                        dive.samples[0].deco,
                        (depth != 0).then_some(Deco::Stop {
                            depth: Depth::from_metres(f64::from(depth) / 10.0),
                            time: None,
                        })
                    );
                    assert_eq!(dive.samples[0].time_to_surface, None);
                    assert_eq!(dive.samples[0].ceiling, None);
                }
            }
        }
        Ok(())
    })
}
