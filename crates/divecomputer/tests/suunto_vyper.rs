//! Synthetic packet replays from the family specification; no hardware captures.
#![cfg(feature = "suunto-vyper")]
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
use divecomputer::protocol::suunto_vyper::{Session, parse, validate_read};
use divecomputer::{checksum::Xor8, transport::Parity};
fn xor(mut d: Vec<u8>) -> Vec<u8> {
    d.push(Xor8::of(&d).value());
    d
}
fn read_reply(address: u16, data: &[u8]) -> Vec<u8> {
    let [hi, lo] = address.to_be_bytes();
    let mut d = vec![5, hi, lo, data.len() as u8];
    d.extend(data);
    xor(d)
}
fn identity(spyder: bool) -> Step {
    let mut data = vec![0; 20];
    let at = if spyder { 0 } else { 14 };
    data[at] = if spyder { 1 } else { 10 };
    data[at + 1] = 2;
    data[at + 2..at + 6].copy_from_slice(&[1, 2, 3, 4]);
    if spyder {
        data[14] = 20;
    }
    step(&[5, 0, 0x16, 20, 7], &read_reply(0x16, &data))
}
fn record(spyder: bool) -> Vec<u8> {
    let mut d = vec![0; if spyder { 11 } else { 14 }];
    d[3] = 20;
    d[5] = 100;
    if !spyder {
        d[6] = 32;
    }
    let at = if spyder { 6 } else { 9 };
    d[at..at + 5].copy_from_slice(&[26, 11, 29, 12, 34]);
    d.extend([20, 0x7e, 0xec, 0x80, 10]);
    if spyder {
        d.push(50);
    } else {
        d.extend([0, 50, 0]);
    }
    d
}
fn stream_step(command: u8, data: &[u8]) -> Step {
    let rev: Vec<_> = data.iter().rev().copied().collect();
    let mut replies = Vec::new();
    for chunk in rev.chunks(32) {
        let mut packet = vec![command, chunk.len() as u8];
        packet.extend(chunk);
        replies.push(Reply::Bytes(xor(packet)));
    }
    replies.push(Reply::Timeout);
    Step {
        write: vec![command, 0xa5, command ^ 0xa5],
        reply: replies,
    }
}
#[test]
fn vyper_and_spyder_replays_cancel_and_cleanup() {
    for spyder in [false, true] {
        let d = record(spyder);
        let stream = Replay::new(vec![identity(spyder), stream_step(8, &d)]);
        let state = stream.serial.clone();
        let mut s = run(Session::open(stream, NoDelay)).unwrap();
        assert_eq!(s.identity().spyder, spyder);
        assert_eq!(s.identity().serial, "01020304");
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
        assert_eq!(dives[0].data(), d);
        run(s.close()).unwrap().finished();
        let state = state.lock().unwrap();
        assert_eq!(state.settings()[0].parity, Parity::Odd);
        assert_eq!(state.dtr(), [true, false]);
        assert_eq!(state.rts(), [true, false, true, false]);
    }
}
#[test]
fn stream_zero_discards_partial_and_stops() {
    let mut packet = vec![8, 3, 1, 2, 3];
    packet = xor(packet);
    packet.extend(xor(vec![8, 0]));
    let stream = Replay::new(vec![identity(false), step(&[8, 0xa5, 0xad], &packet)]);
    let mut s = run(Session::open(stream, NoDelay)).unwrap();
    run(s.download(None, || false, |_| panic!("overwritten dive emitted"))).unwrap();
    run(s.close()).unwrap().finished();
}
#[test]
fn fingerprint_stops_without_callback() {
    let d = record(false);
    let stream = Replay::new(vec![identity(false), stream_step(8, &d)]);
    let mut s = run(Session::open(stream, NoDelay)).unwrap();
    run(s.download(
        Some(&d[9..14]),
        || false,
        |_| panic!("matched dive emitted"),
    ))
    .unwrap();
    run(s.close()).unwrap().finished();
}
#[test]
fn malformed_stream_packet_and_failed_state() {
    let stream = Replay::new(vec![identity(false), step(&[8, 0xa5, 0xad], &[8, 33])]);
    let mut s = run(Session::open(stream, NoDelay)).unwrap();
    assert!(run(s.download(None, || false, stop)).is_err());
    assert!(run(s.download(None, || false, stop)).is_err());
    run(s.close()).unwrap().finished();
}
#[test]
fn read_validation_checks_all_fields() {
    let valid = read_reply(0x123, &[1, 2, 3]);
    validate_read(&valid, 0x123, 3).unwrap();
    for i in 0..valid.len() {
        let mut bad = valid.clone();
        bad[i] ^= 1;
        assert!(validate_read(&bad, 0x123, 3).is_err());
    }
    assert!(validate_read(&valid, 0x124, 3).is_err());
    assert!(validate_read(&valid, 0x123, 0).is_err());
}
#[test]
fn both_record_formats_and_malformed_prefixes() {
    for spyder in [false, true] {
        let data = record(spyder);
        let dive = parse(spyder, &data).unwrap();
        assert_eq!(dive.start.unwrap().year(), 2026);
        assert_eq!(dive.samples.len(), 2);
        assert_eq!(dive.duration.unwrap().as_secs(), 40);
        assert_eq!(dive.tanks.len(), 1);
        for n in 0..data.len() {
            assert!(parse(spyder, &data[..n]).is_err());
        }
    }
    let mut d = record(false);
    d.splice(14..14, [0x87, 36]);
    let dive = parse(false, &d).unwrap();
    assert_eq!(dive.gas_mixes.len(), 2);
    assert!(parse(false, &[0; 200]).is_err());
}
