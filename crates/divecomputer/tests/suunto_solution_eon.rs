//! Synthetic specification-derived records and replay; no hardware evidence.
#![cfg(feature = "suunto-solution-eon")]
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
use divecomputer::protocol::suunto_solution_eon::{Model, Session, extract, parse};
use divecomputer::{Error, checksum::Sum8, transport::StopBits};
fn eon() -> Vec<u8> {
    let mut d = vec![0; 11];
    d[3] = 20;
    d[4] = 0x80;
    d[5] = 32;
    d[6..11].copy_from_slice(&[0x26, 0x11, 0x29, 0x12, 0x34]);
    d.extend([10, 0x7e, 0xf6, 0x80, 50, 0]);
    d
}
fn image() -> Vec<u8> {
    let d = eon();
    let mut image = vec![0; 2304];
    let start = 0x120;
    image[start - 3] = 0x80;
    image[start..start + d.len()].copy_from_slice(&d);
    image[start + d.len()] = 0x82;
    image
}
#[test]
fn eon_profile_dates_events_temperature_and_fingerprint() {
    let d = eon();
    let dive = parse(Model::Eon, &d).unwrap();
    assert_eq!(dive.start.unwrap().year(), 2026);
    assert_eq!(dive.samples.len(), 2);
    assert_eq!(dive.events.len(), 1);
    assert_eq!(dive.duration.unwrap().as_secs(), 40);
    let raw = extract(Model::Eon, &image(), None).unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].data(), d);
    assert_eq!(
        extract(Model::Eon, &image(), Some(raw[0].fingerprint())).unwrap(),
        Vec::<divecomputer::dive::RawDive>::new()
    );
}
#[test]
fn eon_dump_fragmented_checksum_and_cleanup() {
    let image = image();
    let mut reply = image.clone();
    reply.push(Sum8::of(&image).value());
    let stream = Replay::new(vec![step(&[0x50], &reply)]);
    let state = stream.serial.clone();
    let mut session = run(Session::open(stream, NoDelay, Model::Eon)).unwrap();
    let mut count = 0;
    run(session.download(
        None,
        || false,
        |_| {
            count += 1;
            std::ops::ControlFlow::Break(())
        },
    ))
    .unwrap();
    assert_eq!(count, 1);
    let stream = run(session.close()).unwrap();
    stream.finished();
    let state = state.lock().unwrap();
    assert_eq!(state.dtr(), [false]);
    assert_eq!(state.settings()[0].stop_bits, StopBits::Two);
}
#[test]
fn eon_bad_checksum_fails_and_close_still_clears_power() {
    let mut reply = vec![0; 2305];
    reply[2304] = 1;
    let stream = Replay::new(vec![step(&[0x50], &reply)]);
    let state = stream.serial.clone();
    let mut session = run(Session::open(stream, NoDelay, Model::Eon)).unwrap();
    assert!(matches!(run(session.dump()), Err(Error::Protocol(_))));
    assert!(run(session.dump()).is_err());
    run(session.close()).unwrap().finished();
    assert_eq!(state.lock().unwrap().dtr(), [false]);
}
#[test]
fn solution_full_lockstep_dialogue() {
    let mut steps = vec![step(&[255], &[0x3f]), step(&[0x4d, 1, 1], &[1, 1, 0])];
    for address in 1..=255u8 {
        steps.push(step(&[address], &[0]));
        steps.push(step(
            &[13],
            if address == 255 { &[2, 0, 0x80] } else { &[] },
        ));
        if address != 255 {
            steps.last_mut().unwrap().reply = vec![Reply::Bytes(vec![1, address + 1, 0])];
        }
    }
    steps.push(step(&[0x80], &[0x80]));
    steps.push(step(&[0x20], &[0x3f]));
    let stream = Replay::new(steps);
    let state = stream.serial.clone();
    let mut session = run(Session::open(stream, NoDelay, Model::Solution)).unwrap();
    assert_eq!(run(session.dump()).unwrap(), vec![0; 256]);
    run(session.close()).unwrap().finished();
    assert_eq!(state.lock().unwrap().dtr(), [true, false]);
}
#[test]
fn solution_extension_duration_and_malformed_records() {
    let d = [0, 0, 0, 0x7d, 5, 0x81, 0x80, 2];
    let dive = parse(Model::Solution, &d).unwrap();
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(dive.duration.unwrap().as_secs(), 300);
    for n in 0..d.len() {
        assert!(parse(Model::Solution, &d[..n]).is_err());
    }
    assert!(parse(Model::Eon, &[0; 30]).is_err());
    let mut bad = eon();
    bad[7] = 0x1a;
    assert!(parse(Model::Eon, &bad).is_err());
    let mut bad = image();
    bad[0x100] = 0x82;
    assert!(extract(Model::Eon, &bad, None).is_err());
    assert!(extract(Model::Solution, &[0; 256], Some(&[1; 5])).is_err());
}
#[test]
fn solution_value_mismatch_is_error_and_cleanup_remains_available() {
    let stream = Replay::new(vec![
        step(&[255], &[0x3f]),
        step(&[0x4d, 1, 1], &[1, 1, 42]),
        step(&[1], &[43]),
    ]);
    let state = stream.serial.clone();
    let mut s = run(Session::open(stream, NoDelay, Model::Solution)).unwrap();
    assert!(run(s.dump()).is_err());
    run(s.close()).unwrap().finished();
    assert_eq!(state.lock().unwrap().dtr(), [true, false]);
}
