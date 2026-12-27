//! Specification-derived framed serial replays and model-layout fixtures.
#![cfg(feature = "suunto-d9")]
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
use divecomputer::protocol::suunto_d9::{
    Link, Model, ParseOptions, Session, parse, parse_with_options, validate_reply,
};
use divecomputer::{Error, checksum::Xor8};
fn frame(command: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![command];
    f.extend((data.len() as u16).to_be_bytes());
    f.extend(data);
    f.push(Xor8::of(&f).value());
    f
}
fn exchange(link: Link, command: u8, request: &[u8], reply: &[u8]) -> Step {
    let req = frame(command, request);
    let mut resp = if link == Link::D9 {
        req.clone()
    } else {
        Vec::new()
    };
    resp.extend(frame(command, reply));
    step(&req, &resp)
}
fn read(link: Link, address: u16, data: &[u8]) -> Step {
    let [hi, lo] = address.to_be_bytes();
    let params = [hi, lo, data.len() as u8];
    let mut reply = params.to_vec();
    reply.extend(data);
    exchange(link, 5, &params, &reply)
}
fn fixture(code: u8) -> Vec<u8> {
    let (date, time, interval, mode, config, year_first) = match code {
        0x12 => (0x11, 0x0b, 0x18, 0x19, 0x3b, false),
        0x15 => (0x17, 0x0d, 0x1e, 0x1f, 0x84, false),
        0x1c => (0x17, 0x0d, 0x22, 0x21, 0xc1 + 66, true),
        0x1b => (0x13, 0x0d, 0x1e, 0x1d, 0x87 + 48, true),
        0x19 | 0x1e | 0x1f | 0x20 => (0x13, 0x0d, 0x1e, 0x1d, 0x5f + 6, true),
        0x1a | 0x1d => (0x13, 0x0d, 0x1e, 0x1d, 0x5f + 12, true),
        _ => (0x11, 0x0b, 0x18, 0x19, 0x3a, false),
    };
    let mut d = vec![0; config + 7];
    d[1..5].copy_from_slice(
        &(if code == 0x1c {
            0x1892_2062u32
        } else {
            0x1871_c062
        })
        .to_le_bytes(),
    );
    d[9..11].copy_from_slice(&1234u16.to_le_bytes());
    d[time..time + 2].copy_from_slice(&2u16.to_le_bytes());
    d[interval] = 10;
    d[mode] = 0;
    if year_first {
        d[date..date + 7].copy_from_slice(&[0xea, 7, 11, 29, 12, 34, 56]);
    } else {
        d[date..date + 7].copy_from_slice(&[12, 34, 56, 0xea, 7, 11, 29]);
    }
    d[config..config + 7].copy_from_slice(&[1, 0, 0x64, 1, 24, 1, 0]); // divisor 100
    d.extend([0, 1, 0, 0xd2, 4, 3, 4, 2, 1, 1, 0, 10, 0]);
    d
}
fn script(code: u8, link: Link) -> (Vec<Step>, Vec<u8>) {
    let data = fixture(code);
    let start = 0x19au16;
    let mut record = start.to_le_bytes().to_vec();
    let end = start + data.len() as u16 + 4;
    record.extend(end.to_le_bytes());
    record.extend(&data);
    let mut header = start.to_le_bytes().to_vec();
    header.extend(1u16.to_le_bytes());
    header.extend(end.to_le_bytes());
    header.extend(start.to_le_bytes());
    let mut steps = vec![
        exchange(link, 0x0f, &[], &[code, 1, 2, 3]),
        read(
            link,
            if code >= 0x19 { 0x24 } else { 0x23 },
            &[1, 2, 3, 4, 0, 0, 0, 0],
        ),
        read(link, 0x190, &header),
    ];
    for (i, chunk) in record.chunks(120).enumerate() {
        steps.push(read(link, start + (i * 120) as u16, chunk));
    }
    (steps, data)
}
#[test]
fn every_documented_model_layout_parses() {
    for code in (0x0e..=0x15).chain(0x19..=0x20) {
        let d = fixture(code);
        let dive = parse(Model::new(code).unwrap(), &d).unwrap();
        assert_eq!(dive.start.unwrap().year(), 2026, "model {code:x}");
        assert_eq!(dive.samples.len(), 1);
        assert_eq!(dive.events.len(), 2);
        assert_eq!(dive.samples[0].time.as_secs(), 0);
        assert_eq!(
            dive.duration.unwrap().as_secs(),
            if matches!(code, 0x0e | 0x0f | 0x10 | 0x11 | 0x13 | 0x14 | 0x15) {
                120
            } else {
                2
            }
        );
    }
}
#[test]
fn classic_v2_and_is_series_fragmented_downloads_and_cancellation() {
    for code in [0x0e, 0x10, 0x12, 0x15, 0x19, 0x1c] {
        let link = if matches!(code, 0x10 | 0x15) {
            Link::V2
        } else {
            Link::D9
        };
        let (steps, data) = script(code, link);
        let stream = Replay::new(steps);
        let state = stream.serial.clone();
        let mut session = run(Session::open(
            stream,
            NoDelay,
            link,
            if code >= 0x19 { 115_200 } else { 9600 },
        ))
        .unwrap();
        assert_eq!(session.identity().unwrap().serial, "01020304");
        let mut dives = Vec::new();
        run(session.download(
            None,
            || false,
            |d| {
                dives.push(d);
                std::ops::ControlFlow::Break(())
            },
        ))
        .unwrap();
        assert_eq!(dives[0].data(), data);
        assert_eq!(dives[0].fingerprint().len(), 7);
        run(session.close()).unwrap().finished();
        assert_eq!(state.lock().unwrap().dtr(), [true, false]);
    }
}
#[test]
fn framing_checks_every_byte_and_length() {
    let f = frame(15, &[14, 1, 2, 3]);
    assert_eq!(validate_reply(15, &f).unwrap(), [14, 1, 2, 3]);
    for i in 0..f.len() {
        let mut bad = f.clone();
        bad[i] ^= 1;
        assert!(validate_reply(15, &bad).is_err());
    }
    for n in 0..f.len() {
        assert!(validate_reply(15, &f[..n]).is_err());
    }
    assert!(Model::new(0x16).is_err());
}
#[test]
fn every_truncated_event_profile_is_rejected() {
    let data = fixture(14);
    let model = Model::new(14).unwrap();
    for n in 0..data.len() {
        // a header with its complete empty profile is permitted
        if n == data.len() - 10 {
            continue;
        }
        assert!(parse(model, &data[..n]).is_err(), "prefix {n}");
    }
    let mut unknown = data.clone();
    let event = data.len() - 8;
    unknown[event] = 0xff;
    assert!(parse(model, &unknown).is_err());
    let mut bad = data.clone();
    bad[data.len() - 4] = 2;
    assert!(parse(model, &bad).is_err());
}
#[test]
fn bad_echo_fails_open_and_clears_power() {
    let request = frame(15, &[]);
    let mut reply = request.clone();
    reply[0] ^= 1;
    let stream = Replay::new(vec![step(&request, &reply)]);
    let state = stream.serial.clone();
    assert!(matches!(
        run(Session::open(stream, NoDelay, Link::D9, 9600)),
        Err(Error::Protocol(_))
    ));
    assert_eq!(state.lock().unwrap().dtr(), [true, false]);
}
#[test]
fn helo2_uncertain_padding_requires_explicit_policy() {
    let mut data = fixture(0x15);
    let p = 0x84 + 5;
    data.splice(p..p, [0xff; 12]);
    let model = Model::new(0x15).unwrap();
    assert!(matches!(parse(model, &data), Err(Error::Unsupported(_))));
    let options = ParseOptions {
        helo2_extra_block: true,
        extended_gas_event: None,
    };
    assert!(parse_with_options(model, &data, options).is_ok());
}
#[test]
fn channel_periods_temperature_pressure_and_no_reading_sentinel() {
    let mut data = fixture(14);
    data.truncate(0x3a);
    data.extend([3, 0, 0x64, 1, 24, 0x68, 2, 16, 0x74, 1, 0]);
    data.extend([1, 0, 0, 100, 0]);
    data.extend(1000u16.to_le_bytes());
    data.extend(2000u16.to_le_bytes());
    data.push(u8::from_ne_bytes((-5i8).to_ne_bytes()));
    data.extend(900u16.to_le_bytes());
    data.push(u8::from_ne_bytes((-4i8).to_ne_bytes()));
    let model = Model::new(14).unwrap();
    let dive = parse(model, &data).unwrap();
    assert_eq!(dive.samples.len(), 2);
    assert_eq!(dive.samples[0].depth.unwrap().metres(), 10.0);
    assert_eq!(dive.samples[0].temperature.unwrap().celsius(), -5.0);
    assert_eq!(dive.samples[0].pressures[0].pressure.bar(), 200.0);
    assert_eq!(dive.samples[1].pressures, []);
    assert_eq!(dive.samples[1].time.as_secs(), 10);
    assert_eq!(dive.tanks[0].begin_pressure.unwrap().bar(), 200.0);
    let pressure_at = 0x3a + 11 + 5 + 2;
    data[pressure_at..pressure_at + 2].copy_from_slice(&0xffffu16.to_le_bytes());
    let dive = parse(model, &data).unwrap();
    assert_eq!(dive.samples[0].pressures, []);
    assert!(dive.tanks[0].begin_pressure.is_none());
}
#[test]
fn dx_extended_gas_event_requires_policy_and_checks_composition() {
    let mut data = fixture(0x1c);
    data[0x21] = 5;
    data[0x31] = 0x80;
    for entry in 0..11 {
        data[0xc1 + entry * 6 + 1] = 21;
    }
    let event = data.len() - 8;
    data.truncate(event);
    data.extend([6, 0x80, 0, 21, 10, 2, 1, 1, 0, 10, 0]);
    let model = Model::new(0x1c).unwrap();
    assert!(matches!(parse(model, &data), Err(Error::Unsupported(_))));
    let options = ParseOptions {
        helo2_extra_block: false,
        extended_gas_event: Some(true),
    };
    let dive = parse_with_options(model, &data, options).unwrap();
    assert_eq!(dive.gas_mixes.len(), 11);
    assert_eq!(dive.events.len(), 3);
    assert_eq!(dive.events[2].time.as_secs(), 2);
    data[event + 3] = 32;
    assert!(parse_with_options(model, &data, options).is_err());
}
#[test]
fn alternate_is_series_and_dx_logbook_ids() {
    for (code, id, table, entries) in [
        (0x1au8, 0x1871_c063u32, 0x5f, 3),
        (0x1a, 0x1872_4062, 0x67, 3),
        (0x1c, 0x1892_4062, 0xc3, 11),
    ] {
        let original = fixture(code);
        let old_config = if code == 0x1c { 0xc1 + 66 } else { 0x5f + 12 };
        let mut data = original[..old_config].to_vec();
        data.resize(table + entries * 6, 0);
        data.extend(&original[old_config..]);
        data[1..5].copy_from_slice(&id.to_le_bytes());
        assert!(parse(Model::new(code).unwrap(), &data).is_ok(), "{id:x}");
    }
}
#[test]
fn linked_record_wraps_exclusive_ring_end() {
    let link = Link::D9;
    let data = fixture(0x0e);
    let start = 0x7ff0u16;
    let first = 0x7ffeusize - usize::from(start);
    let end = 0x19au16 + (data.len() + 4 - first) as u16;
    let mut record = start.to_le_bytes().to_vec();
    record.extend(end.to_le_bytes());
    record.extend(&data);
    let mut header = start.to_le_bytes().to_vec();
    header.extend(1u16.to_le_bytes());
    header.extend(end.to_le_bytes());
    header.extend(start.to_le_bytes());
    let steps = vec![
        exchange(link, 15, &[], &[14, 1, 2, 3]),
        read(link, 0x23, &[1, 2, 3, 4, 0, 0, 0, 0]),
        read(link, 0x190, &header),
        read(link, start, &record[..first]),
        read(link, 0x19a, &record[first..]),
    ];
    let mut session = run(Session::open(Replay::new(steps), NoDelay, link, 9600)).unwrap();
    let mut out = Vec::new();
    run(session.download(
        None,
        || false,
        |d| {
            out.push(d);
            std::ops::ControlFlow::Break(())
        },
    ))
    .unwrap();
    assert_eq!(out[0].data(), data);
    run(session.close()).unwrap().finished();
}
#[test]
fn incomplete_linked_record_is_skipped_and_reported() {
    let link = Link::V2;
    let (mut steps, _) = script(0x10, link);
    let last = steps.last_mut().unwrap();
    let reply = match last.reply.first_mut().unwrap() {
        Reply::Bytes(bytes) => bytes,
        Reply::Timeout => panic!("expected frame"),
    };
    // No V2 echo. Payload prefix is address/count, then previous/next pointers.
    reply[8..10].copy_from_slice(&0x19au16.to_le_bytes());
    let last = reply.len() - 1;
    reply[last] = Xor8::of(&reply[..last]).value();
    let mut session = run(Session::open(Replay::new(steps), NoDelay, link, 9600)).unwrap();
    assert!(
        run(session.download(None, || false, |_| panic!("incomplete record emitted"))).is_err()
    );
    run(session.close()).unwrap().finished();
}
