//! Synthetic legacy OSTC dumps and Frog sessions, derived only from factual docs.
#![cfg(feature = "hw-ostc-legacy")]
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
#[path = "../src/protocol/hw_ostc3/test_fixtures.rs"]
mod fixtures;
use common::*;
use divecomputer::protocol::{
    hw_ostc_legacy::{DatePolicy, FrogSession, ParseOptions, Session, extract, parse, parse_frog},
    hw_ostc3::{DownloadOptions, Generation},
};
use fixtures::*;
fn options() -> ParseOptions {
    ParseOptions {
        date_policy: Some(DatePolicy::TotalRoundedMinutes),
        ..ParseOptions::default()
    }
}
fn dump(firmware: u16, serial: u16) -> Vec<u8> {
    let mut d = vec![0; 266 + if firmware > 0x015a { 65536 } else { 32768 }];
    d[..6].copy_from_slice(&[0xaa, 0xaa, 0xaa, 0xaa, 0xaa, 0x55]);
    d[6..8].copy_from_slice(&serial.to_le_bytes());
    d[264..266].copy_from_slice(&firmware.to_be_bytes());
    let record = legacy(0x21);
    let start = d.len() - record.len();
    d[start..].copy_from_slice(&record);
    d
}
#[test]
fn both_memory_sizes_and_model_conventions() {
    for (firmware, serial, model) in [
        (0x015a, 300, 0),
        (0x015b, 301, 1),
        (0x025e, 2049, 2),
        (0x025e, 7001, 3),
    ] {
        let image = dump(firmware, serial);
        let stream = Replay::new(vec![step(&[0x61], &image), step(&[0x61], &image)]);
        let mut session = run(Session::open_serial(stream, NoDelay)).unwrap();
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
        let downloaded = run(session.dump()).unwrap();
        assert_eq!(downloaded.identity.inferred_model, model);
        assert_eq!(downloaded.raw, image);
        session.into_inner().finished();
    }
}
#[test]
fn all_legacy_header_versions_and_date_policies() {
    for version in [0x20, 0x21, 0x22] {
        let record = legacy(version);
        let dive = if version == 0x22 {
            parse_frog(&record, options())
        } else {
            parse(&record, options())
        }
        .unwrap();
        assert_eq!(dive.samples.len(), 1);
        assert_eq!(dive.samples[0].depth.unwrap().metres(), 1.0);
        assert_eq!(dive.duration.unwrap().as_secs(), 123);
        assert_eq!(
            dive.start.unwrap().minute(),
            if version == 0x20 { 31 } else { 32 }
        );
    }
}
#[test]
fn extract_fingerprint_and_skip_incomplete_oldest() {
    let mut d = dump(0x025e, 1234);
    d[300..303].copy_from_slice(&[0xfa, 0xfa, 0x21]);
    let out = extract(&d, None).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(
        extract(&d, Some(out[0].fingerprint())).unwrap(),
        Vec::<divecomputer::dive::RawDive>::new()
    );
    let mut bad = d.clone();
    bad[0] = 0;
    assert!(extract(&bad, None).is_err());
    assert!(extract(&d[..d.len() - 1], None).is_err());
}
#[test]
fn frog_no_echo_headers_and_ring_length() {
    let record = legacy(0x22);
    let mut header = record[..256].to_vec();
    u24(&mut header, 2, 100);
    u24(&mut header, 5, 100 + 6 + record.len() - 256);
    let mut table = vec![255; 65536];
    table[7 * 256..8 * 256].copy_from_slice(&header);
    let mut full = header;
    full.extend(&record[256..]);
    let mut identity = vec![0; 17];
    identity[..2].copy_from_slice(&1234u16.to_le_bytes());
    let mut table_reply = table;
    table_reply.push(0x4d);
    let mut id_reply = vec![0x69];
    id_reply.extend(identity);
    id_reply.push(0x4d);
    let mut dive_reply = full;
    dive_reply.push(0x4d);
    let stream = Replay::new(vec![
        step(&[0xbb], &[0x4d]),
        step(&[0x69], &id_reply),
        step(&[0x61], &table_reply),
        step(&[0x66], &[0x66]),
        step(&[7], &dive_reply),
        step(&[255], &[255]),
    ]);
    let mut session = run(FrogSession::open_serial(stream, NoDelay, Generation::Frog)).unwrap();
    let mut dives = Vec::new();
    run(session.download(
        DownloadOptions::default(),
        None,
        || false,
        |raw| {
            dives.push(raw);
            std::ops::ControlFlow::Break(())
        },
    ))
    .unwrap();
    assert_eq!(dives.len(), 1);
    assert_eq!(dives[0].data().len(), record.len());
    run(session.close()).unwrap().finished();
}
#[test]
fn malformed_prefixes_trailers_and_unknown_versions() {
    let record = legacy(0x21);
    for n in 0..record.len() {
        if n == 57 {
            continue;
        }
        assert!(parse(&record[..n], options()).is_err(), "prefix {n}");
    }
    let mut bad = record;
    bad[2] = 0x25;
    assert!(parse(&bad, options()).is_err());
}
