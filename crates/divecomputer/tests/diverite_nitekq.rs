//! Synthetic `NiTek` Q serial blocks and tagged-record fixtures, without captures.
#![cfg(feature = "diverite-nitekq")]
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
mod common;
use common::*;
use divecomputer::dive::DiveMode;
use divecomputer::protocol::diverite_nitekq::{Session, extract, parse};
fn profile(metric: bool, closed: bool) -> Vec<u8> {
    let mut p = vec![0; 27];
    p[0] = 255;
    p[1] = 1;
    p[0x10] = if metric { 4 } else { 0 };
    p[0x11] = 20;
    p.extend([
        255,
        4,
        0,
        0,
        0,
        32,
        0,
        255,
        if closed { 3 } else { 2 },
        1,
        44,
    ]);
    if closed {
        p.push(255);
    }
    p
}
fn record(metric: bool, closed: bool) -> Vec<u8> {
    let mut r = vec![26, 11, 29, 12, 34, 56];
    r.extend(profile(metric, closed));
    r
}
fn image() -> Vec<u8> {
    let mut data = vec![0; 32768];
    let profile = profile(true, false);
    data[0x320..0x326].copy_from_slice(&[26, 11, 29, 12, 34, 56]);
    data[0x384..0x386].copy_from_slice(&0x3e8u16.to_be_bytes());
    data[0x3e6..0x3e8].copy_from_slice(&(0x3e8 + profile.len() as u16).to_be_bytes());
    data[0x3e8..0x3e8 + profile.len()].copy_from_slice(&profile);
    data
}
#[test]
fn fragmented_dump_retains_unknown_checksums_and_upload() {
    let image = image();
    let mut id = vec![0; 32];
    id[10..14].copy_from_slice(&12345u32.to_be_bytes());
    let mut steps = vec![
        step(&[0x48], &id),
        step(&[0x55], &[0x5a; 258]),
        Step {
            write: vec![0x52],
            reply: vec![],
        },
    ];
    for (i, block) in image.chunks(256).enumerate() {
        let mut reply = block.to_vec();
        reply.extend([i as u8, !(i as u8)]);
        steps.push(step(&[0x42], &reply));
    }
    // The dump is replayed twice: once for the dive callback, once for the image.
    steps.extend_from_within(1..);
    steps.push(Step {
        write: vec![0x44],
        reply: vec![],
    });
    let stream = Replay::new(steps);
    let mut s = run(Session::open(stream, NoDelay)).unwrap();
    assert_eq!(s.identity().serial, 12345);
    let mut dives = Vec::new();
    run(s.download(
        None,
        || false,
        |d| {
            dives.push(d);
            std::ops::ControlFlow::Break(())
        },
    ))
    .unwrap();
    let dump = run(s.dump()).unwrap();
    assert_eq!(dump.memory, image);
    assert_eq!(dump.checksums.len(), 128);
    assert_eq!(dump.checksums[17], [17, !17]);
    assert_eq!(dump.upload, [0x5a; 258]);
    assert_eq!(dives[0].data(), record(true, false));
    run(s.close()).unwrap().finished();
}
#[test]
fn metric_imperial_and_cc_samples() {
    for metric in [false, true] {
        for closed in [false, true] {
            let dive = parse(&record(metric, closed)).unwrap();
            assert_eq!(
                dive.mode,
                Some(if closed {
                    DiveMode::ClosedCircuit
                } else {
                    DiveMode::OpenCircuit
                })
            );
            assert_eq!(dive.samples.len(), 1);
            assert_eq!(dive.duration.unwrap().as_secs(), 20);
            let expected = if metric { 30.0 } else { 9.144 };
            assert!((dive.samples[0].depth.unwrap().metres() - expected).abs() < 0.000_001);
            if closed {
                assert_eq!(dive.samples[0].ppo2.unwrap().bar(), 2.55);
            }
        }
    }
}
#[test]
fn fingerprint_and_wrapped_ring() {
    let original = image();
    let raw = extract(&original, None).unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(
        extract(&original, Some(raw[0].fingerprint())).unwrap(),
        Vec::<divecomputer::dive::RawDive>::new()
    );
    let mut wrapped = original;
    let p = profile(true, false);
    wrapped[0x3e8..0x3e8 + p.len()].fill(0);
    wrapped[0x384..0x386].copy_from_slice(&0x7ffau16.to_be_bytes());
    wrapped[0x7ffa..].copy_from_slice(&p[..6]);
    wrapped[0x3e8..0x3e8 + p.len() - 6].copy_from_slice(&p[6..]);
    wrapped[0x3e6..0x3e8].copy_from_slice(&(0x3e8 + p.len() as u16 - 6).to_be_bytes());
    assert_eq!(extract(&wrapped, None).unwrap()[0].data(), raw[0].data());
}
#[test]
fn malformed_records_and_pointers() {
    let data = record(true, true);
    for n in 0..data.len() {
        // An empty profile or a complete settings/gas/mode prefix is valid.
        if [6, 33, 40, 42].contains(&n) {
            continue;
        }
        assert!(parse(&data[..n]).is_err(), "prefix {n}");
    }
    let mut bad = data.clone();
    bad[6 + 0x11] = 0;
    assert!(parse(&bad).is_err());
    let mut bad = data.clone();
    bad[6 + 27 + 5] = 99;
    bad[6 + 27 + 6] = 99;
    assert!(parse(&bad).is_err());
    assert!(parse(&[26, 11, 29, 12, 34, 56, 0, 1]).is_err());
    let mut bad = image();
    bad[0x3e6..0x3e8].copy_from_slice(&0x8000u16.to_be_bytes());
    assert!(extract(&bad, None).is_err());
}
