// Replay methods intentionally model asynchronous transport I/O.
#![allow(clippy::unused_async_trait_impl)]
//! Synthetic specification-derived tests. These are not captured device traffic.
#![cfg(feature = "deepblu-cosmiq")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]

mod common;
use common::run;
use core::{ops::ControlFlow, time::Duration};
use divecomputer::protocol::deepblu_cosmiq::{Session, packet, parse, parse_with_density};
use divecomputer::{Error, Result, dive::DiveMode, transport::ByteStream};
use std::{collections::VecDeque, fmt::Write};

fn response(command: u8, bytes: &[u8]) -> Vec<u8> {
    // Independent test encoder, so production encode/decode do not validate each other.
    let length = u8::try_from(bytes.len() * 2).unwrap_or_default();
    let checksum = bytes
        .iter()
        .fold(command.wrapping_add(length), |sum, byte| {
            sum.wrapping_add(*byte)
        })
        .wrapping_neg();
    let mut text = format!("${command:02X}{checksum:02X}{length:02X}");
    for byte in bytes {
        let _ = write!(text, "{byte:02X}");
    }
    text.push('\n');
    text.into_bytes()
}

fn header(day: u8, mode: u8) -> Vec<u8> {
    let mut h = vec![0; 36];
    h[2] = mode;
    h[3] = 32;
    h[4..6].copy_from_slice(&(0xe000u16 | 0x03e8).to_le_bytes());
    h[6..8].copy_from_slice(&2024u16.to_le_bytes());
    h[8..12].copy_from_slice(&[day, 2, 34, 12]);
    h[12..14].copy_from_slice(&42u16.to_le_bytes());
    h[22..24].copy_from_slice(&3000u16.to_le_bytes());
    h[26] = 5;
    h
}

fn sample(temperature: u16, pressure: u16) -> Vec<u8> {
    [temperature.to_le_bytes(), pressure.to_le_bytes()].concat()
}

type Exchange = (Vec<u8>, Vec<u8>);

struct Replay {
    // Each write releases the corresponding device response, proving command order.
    exchanges: VecDeque<Exchange>,
    input: VecDeque<u8>,
    purged: bool,
}
impl Replay {
    fn new(exchanges: Vec<Exchange>) -> Self {
        Self {
            exchanges: exchanges.into(),
            input: VecDeque::new(),
            purged: false,
        }
    }
    fn finished(&self) {
        assert!(self.exchanges.is_empty());
        assert!(self.input.is_empty());
        assert!(self.purged);
    }
}
impl ByteStream for Replay {
    async fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        assert_eq!(timeout, Duration::from_millis(1000));
        let byte = self.input.pop_front().ok_or(Error::Timeout)?;
        let slot = buf.first_mut().ok_or(Error::Disconnected)?;
        *slot = byte;
        Ok(1)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert!(self.purged);
        assert!(
            self.input.is_empty(),
            "new command before response stream consumed"
        );
        let (expected, response) = self.exchanges.pop_front().ok_or(Error::Disconnected)?;
        assert_eq!(data, expected);
        self.input.extend(response);
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.purged = true;
        self.input.clear();
        Ok(())
    }
}
fn exchange(command: u8, request: &[u8], answer: &[u8]) -> Result<Exchange> {
    Ok((packet::encode(command, request)?, response(command, answer)))
}
fn prefix(count: u8) -> Result<Vec<Exchange>> {
    Ok(vec![
        exchange(0x58, &[0], &[0xc7])?,
        exchange(0x5a, &[0], &[1, 2, 3, 4, 5, 6])?,
        exchange(0x40, &[0], &[count])?,
    ])
}
fn header_exchange(number: u8, header: &[u8]) -> Result<Exchange> {
    let mut answer = response(0x41, &[36]);
    for chunk in header.chunks(7) {
        answer.extend(response(0x42, chunk));
    }
    Ok((packet::encode(0x41, &[number])?, answer))
}
fn profile_exchange(number: u8, profile: &[u8]) -> Result<Exchange> {
    let mut answer = response(
        0x43,
        &u16::try_from(profile.len())
            .unwrap_or_default()
            .to_be_bytes(),
    );
    for chunk in profile.chunks(3) {
        answer.extend(response(0x44, chunk));
    }
    Ok((packet::encode(0x43, &[number])?, answer))
}

#[test]
fn spec_frames_and_malformed_frames() -> Result<()> {
    assert_eq!(packet::encode(0x58, &[0])?, b"#58A60200\n");
    assert_eq!(packet::encode(0x40, &[0])?, b"#40BE0200\n");
    assert_eq!(packet::encode(0x41, &[1])?, b"#41BC0201\n");
    assert_eq!(packet::decode(b"$58A60200\n", 0x58)?, [0]);
    for bad in [
        b"#58A60200\n".as_slice(),
        b"$58A60200",
        b"$58A70200\n",
        b"$58a60200\n",
        b"$58A60400\n",
        b"$58A6020Z\n",
        b"$58A6020\n",
        b"$\n",
    ] {
        assert!(packet::decode(bad, 0x58).is_err(), "{bad:?}");
    }
    assert!(packet::decode(b"$58A60200\n", 0x40).is_err());
    assert!(packet::encode(0x44, &[0; 21]).is_err());
    for size in 0..=20 {
        let data = vec![0xff; size];
        assert_eq!(packet::decode(&response(0x44, &data), 0x44)?, data);
    }
    Ok(())
}

#[test]
fn synthetic_sequential_replay_and_parser() -> Result<()> {
    run(async {
        let h = header(29, 2);
        let profile = [sample(231, 2000), vec![0xff; 4], sample(220, 3000)].concat();
        let mut script = prefix(1)?;
        script.push(header_exchange(1, &h)?);
        script.push(profile_exchange(1, &profile)?);
        let mut session = Session::new(Replay::new(script));
        let identity = session.identify().await?;
        assert_eq!(identity.firmware, 7);
        assert_eq!(identity.serial, 0x0403_0201);
        assert_eq!(identity.mac, [1, 2, 3, 4, 5, 6]);
        let mut dives = Vec::new();
        session
            .download(
                None,
                || false,
                |raw| {
                    dives.push(raw);
                    ControlFlow::Continue(())
                },
            )
            .await?;
        session.into_inner().finished();
        assert_eq!(dives.len(), 1);
        assert_eq!(dives[0].fingerprint(), &h[6..12]);
        assert_eq!(dives[0].data(), [h, profile].concat());
        let dive = parse(dives[0].data())?;
        assert_eq!(
            dive.start.map(|date| date.to_string()),
            Some("2024-02-29T12:34:00".into())
        );
        assert_eq!(dive.duration, Some(Duration::from_secs(42 * 60)));
        assert_eq!(dive.mode, Some(DiveMode::OpenCircuit));
        assert_eq!(dive.utc_offset, None);
        assert_eq!(dive.water_density, None);
        assert_eq!(dive.samples.len(), 2);
        assert_eq!(dive.samples[0].time, Duration::from_secs(5));
        assert_eq!(dive.samples[1].time, Duration::from_secs(10));
        assert_eq!(
            dive.samples[0]
                .temperature
                .map(divecomputer::units::Temperature::celsius),
            Some(23.1)
        );
        assert_eq!(
            dive.surface_pressure
                .map(divecomputer::units::Pressure::bar),
            Some(1.0)
        );
        assert_eq!(dive.gas_mixes[0].oxygen.percent(), 32.0);
        let expected = 2000.0 * 100.0 / (1025.0 * 9.80665);
        assert!(
            dive.max_depth
                .is_some_and(|value| (value.metres() - expected).abs() < 1e-9)
        );
        Ok(())
    })
}

#[test]
fn fingerprint_and_callback_stop_before_profile_requests() -> Result<()> {
    run(async {
        let newest = header(29, 2);
        let older = header(28, 2);
        let mut script = prefix(2)?;
        script.push(header_exchange(1, &newest)?);
        script.push(header_exchange(2, &older)?);
        script.push(profile_exchange(1, &[])?);
        let mut session = Session::new(Replay::new(script));
        session.identify().await?;
        let mut seen = 0;
        session
            .download(
                Some(&older[6..12]),
                || false,
                |_| {
                    seen += 1;
                    ControlFlow::Continue(())
                },
            )
            .await?;
        assert_eq!(seen, 1);
        session.into_inner().finished();
        let mut script = prefix(2)?;
        script.push(header_exchange(1, &newest)?);
        script.push(header_exchange(2, &older)?);
        script.push(profile_exchange(1, &[])?);
        let mut session = Session::new(Replay::new(script));
        session.identify().await?;
        session
            .download(None, || false, |_| ControlFlow::Break(()))
            .await?;
        session.into_inner().finished();
        let mut script = prefix(2)?;
        script.push(header_exchange(1, &newest)?);
        let mut session = Session::new(Replay::new(script));
        session.identify().await?;
        session
            .download(Some(&newest[6..12]), || false, |_| unreachable!())
            .await?;
        session.into_inner().finished();
        Ok(())
    })
}

#[test]
fn malformed_lengths_streams_and_failed_session() -> Result<()> {
    run(async {
        for tail in [
            response(0x41, &[35]),
            [response(0x41, &[36]), response(0x42, &[])].concat(),
            [response(0x41, &[36]), response(0x44, &[0])].concat(),
            [
                response(0x41, &[36]),
                response(0x42, &[0; 20]),
                response(0x42, &[0; 20]),
            ]
            .concat(),
            vec![b'$'; 48],
            vec![],
        ] {
            let mut script = prefix(1)?;
            script.push((packet::encode(0x41, &[1])?, tail));
            let mut session = Session::new(Replay::new(script));
            session.identify().await?;
            assert!(
                session
                    .download(None, || false, |_| ControlFlow::Continue(()))
                    .await
                    .is_err()
            );
            assert!(session.count().await.is_err());
        }
        for size in [vec![1], vec![0, 3], vec![0, 4, 0]] {
            let mut script = prefix(1)?;
            script.push(header_exchange(1, &header(29, 2))?);
            script.push(exchange(0x43, &[1], &size)?);
            let mut session = Session::new(Replay::new(script));
            session.identify().await?;
            assert!(
                session
                    .download(None, || false, |_| ControlFlow::Continue(()))
                    .await
                    .is_err()
            );
        }
        Ok(())
    })
}

#[test]
fn pure_parser_rejects_invalid_data_and_handles_modes() -> Result<()> {
    let h = header(29, 2);
    for size in 0..36 {
        assert!(parse(&h[..size]).is_err());
    }
    for size in 1..4 {
        assert!(parse(&[h.clone(), vec![0; size]].concat()).is_err());
    }
    for (offset, value) in [
        (2, 0),
        (3, 0),
        (3, 101),
        (8, 30),
        (9, 0),
        (10, 60),
        (11, 24),
        (26, 0),
    ] {
        let mut bad = h.clone();
        bad[offset] = value;
        assert!(parse(&bad).is_err(), "offset {offset}");
    }
    let mut bad = h.clone();
    bad[4..6].fill(0);
    assert!(parse(&bad).is_err());
    for density in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MIN_POSITIVE] {
        assert!(parse_with_density(&h, density).is_err());
    }
    let fresh = parse_with_density(&h, 1000.0)?;
    assert!(
        fresh
            .max_depth
            .is_some_and(|d| (d.metres() - 200.0 / 9.80665).abs() < 1e-9)
    );
    for (mode, seconds) in [(3, 2520), (4, 42)] {
        let mut raw = header(29, mode);
        raw[3] = 255;
        let dive = parse(&raw)?;
        assert_eq!(dive.duration, Some(Duration::from_secs(seconds)));
        assert_eq!(dive.gas_mixes, Vec::<divecomputer::dive::GasMix>::new());
    }
    Ok(())
}

#[test]
fn empty_device_and_preconditions() -> Result<()> {
    run(async {
        let mut session = Session::new(Replay::new(prefix(0)?));
        assert!(session.count().await.is_err());
        assert!(
            session
                .download(None, || false, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        session.identify().await?;
        assert!(session.identify().await.is_err());
        assert!(
            session
                .download(Some(&[1; 5]), || false, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        let mut delivered = 0;
        session
            .download(
                None,
                || false,
                |_| {
                    delivered += 1;
                    ControlFlow::Continue(())
                },
            )
            .await?;
        assert_eq!(delivered, 0);
        session.into_inner().finished();
        Ok(())
    })
}

#[test]
fn malformed_identity_and_profile_streams() -> Result<()> {
    run(async {
        for firmware in [vec![], vec![1, 2]] {
            let mut session = Session::new(Replay::new(vec![exchange(0x58, &[0], &firmware)?]));
            assert!(session.identify().await.is_err());
            assert!(session.identify().await.is_err());
            session.into_inner().finished();
        }
        for mac in [vec![], vec![1; 5], vec![1; 7]] {
            let mut session = Session::new(Replay::new(vec![
                exchange(0x58, &[0], &[1])?,
                exchange(0x5a, &[0], &mac)?,
            ]));
            assert!(session.identify().await.is_err());
            assert!(session.count().await.is_err());
            session.into_inner().finished();
        }
        for tail in [
            vec![],
            response(0x44, &[]),
            response(0x44, &[0; 5]),
            response(0x42, &[0; 4]),
            response(0x44, &[0; 3]),
        ] {
            let mut script = prefix(1)?;
            script.push(header_exchange(1, &header(29, 2))?);
            let mut reply = response(0x43, &[0, 4]);
            reply.extend(tail);
            script.push((packet::encode(0x43, &[1])?, reply));
            let mut session = Session::new(Replay::new(script));
            session.identify().await?;
            let mut delivered = 0;
            assert!(
                session
                    .download(
                        None,
                        || false,
                        |_| {
                            delivered += 1;
                            ControlFlow::Continue(())
                        }
                    )
                    .await
                    .is_err()
            );
            assert_eq!(delivered, 0);
            assert!(session.count().await.is_err());
        }
        Ok(())
    })
}
