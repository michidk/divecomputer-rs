//! Synthetic hwOS/OSTC4 byte streams, log variants and credited BLE UART packets.
#![cfg(feature = "hw-ostc3")]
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
use divecomputer::protocol::hw_ostc3::{
    DatePolicy, DownloadOptions, Generation, LogFamily, ParseOptions, PressureUnit, Session,
    ble::{CreditLink, CreditStream, Notification, RadioProfile},
    parse, parse_with_options,
};
use divecomputer::{Error, Result, transport::ByteStream};
use fixtures::*;
use std::{collections::VecDeque, time::Duration};
fn fixed(command: u8, data: &[u8]) -> Step {
    let mut reply = vec![command];
    reply.extend(data);
    reply.push(0x4d);
    step(&[command], &reply)
}
fn open_steps(ostc4: bool) -> Vec<Step> {
    let mut identity = vec![0; 64];
    identity[..4].copy_from_slice(&[0x39, 0x30, 3, 94]);
    vec![
        fixed(0xbb, &[]),
        fixed(
            0x60,
            if ostc4 {
                &[0, 0x3b, 0, 0, 0x43]
            } else {
                &[0, 0x13, 0, 2, 0]
            },
        ),
        fixed(0x69, &identity),
    ]
}
fn replay(ostc4: bool, full: bool, invalid_profile: bool) -> (Replay, Vec<u8>) {
    let record = modern(0x24, ostc4);
    let header = &record[..256];
    let entry = if full {
        header.to_vec()
    } else {
        compact(header)
    };
    let mut table = vec![255; if full { 65536 } else { 4096 }];
    let width = entry.len();
    table[7 * width..8 * width].copy_from_slice(&entry);
    let mut steps = open_steps(ostc4);
    if full {
        steps.push(step(&[0x6d], &[0x4d]));
        steps.push(fixed(0x61, &table));
    } else {
        steps.push(fixed(0x6d, &table));
    }
    steps.push(step(&[0x66], &[0x66]));
    let mut response = record.clone();
    if invalid_profile {
        let len = response.len();
        response[len - 1] = 0;
    }
    response.push(0x4d);
    steps.push(step(&[7], &response));
    steps.push(step(&[255], &[255]));
    (Replay::new(steps), record)
}
#[test]
fn compact_full_fallback_and_generation_replays() {
    for ostc4 in [false, true] {
        for full in [false, true] {
            let (stream, record) = replay(ostc4, full, false);
            let mut s = run(Session::open_serial(
                stream,
                NoDelay,
                if ostc4 {
                    Generation::Ostc4Or5
                } else {
                    Generation::HwOs
                },
            ))
            .unwrap();
            assert_eq!(s.identity().serial, 12345);
            let mut dives = Vec::new();
            run(s.download(
                DownloadOptions::default(),
                None,
                || false,
                |d| {
                    dives.push(d);
                    std::ops::ControlFlow::Break(())
                },
            ))
            .unwrap();
            assert_eq!(dives[0].data(), record);
            run(s.close()).unwrap().finished();
        }
    }
}
#[test]
fn invalid_profile_retains_header_only() {
    let (stream, _) = replay(false, false, true);
    let mut s = run(Session::open(stream, NoDelay, Generation::HwOs)).unwrap();
    let mut dives = Vec::new();
    run(s.download(
        DownloadOptions::default(),
        None,
        || false,
        |d| {
            dives.push(d);
            std::ops::ControlFlow::Continue(())
        },
    ))
    .unwrap();
    assert_eq!(dives[0].data().len(), 256);
    assert_eq!(parse(LogFamily::HwOs, dives[0].data()).unwrap().samples, []);
    run(s.close()).unwrap().finished();
}
#[test]
fn explicit_fingerprint_stops_before_get_dive() {
    let record = modern(0x24, false);
    let mut table = vec![255; 4096];
    table[..16].copy_from_slice(&compact(&record));
    let mut steps = open_steps(false);
    steps.push(fixed(0x6d, &table));
    steps.push(step(&[255], &[255]));
    let mut s = run(Session::open(Replay::new(steps), NoDelay, Generation::HwOs)).unwrap();
    run(s.download(
        DownloadOptions::default(),
        Some(&record[12..17]),
        || false,
        |_| panic!("fingerprint emitted"),
    ))
    .unwrap();
    run(s.close()).unwrap().finished();
}
#[test]
fn both_modern_versions_and_end_date_policies() {
    for version in [0x23, 0x24] {
        let record = modern(version, false);
        let options = ParseOptions {
            date_policy: Some(DatePolicy::TotalRoundedMinutes),
            ..ParseOptions::default()
        };
        let dive = parse_with_options(LogFamily::HwOs, &record, options).unwrap();
        assert_eq!(dive.samples.len(), 1);
        assert_eq!(dive.samples[0].time.as_secs(), 10);
        assert_eq!(
            dive.start.unwrap().minute(),
            if version == 0x23 { 32 } else { 34 }
        );
        if version == 0x23 {
            assert!(matches!(
                parse(LogFamily::HwOs, &record),
                Err(Error::Unsupported(_))
            ));
            let options = ParseOptions {
                date_policy: Some(DatePolicy::DiveTime),
                ..ParseOptions::default()
            };
            let dive = parse_with_options(LogFamily::HwOs, &record, options).unwrap();
            assert_eq!(dive.start.unwrap().minute(), 31);
            assert_eq!(dive.start.unwrap().second(), 57);
        }
    }
}
#[test]
fn sample_event_payloads_unknown_fields_and_gas_switch() {
    let mut record = modern(0x24, false);
    record.truncate(256);
    record[32..36].copy_from_slice(&[32, 0, 0, 2]);
    let mut profile = vec![0, 0, 0, 10, 2, 99, 2, 1, 1, 2, 1];
    profile.extend([100, 0, 0x86, 0x21, 2, 0xab, 0xcd, 0, 160]);
    profile.extend([0xfd, 0xfd]);
    let length = profile.len() + 3;
    u24(&mut record, 9, length);
    u24(&mut profile, 0, length);
    record.extend(profile);
    let dive = parse(LogFamily::HwOs, &record).unwrap();
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(dive.events.len(), 3);
    assert_eq!(dive.gas_mixes.len(), 2);
    assert_eq!(dive.samples[0].depth.unwrap().metres(), 1.0);
}
#[test]
fn malformed_headers_fields_and_sample_prefixes() {
    let record = modern(0x24, false);
    for n in 0..record.len() {
        if n == 256 {
            continue;
        }
        assert!(parse(LogFamily::HwOs, &record[..n]).is_err(), "prefix {n}");
    }
    let mut bad = record.clone();
    bad[254] = 0;
    assert!(parse(LogFamily::HwOs, &bad).is_err());
    let mut bad = record.clone();
    bad[256 + 6] = 3;
    assert!(parse(LogFamily::HwOs, &bad).is_err());
    let mut bad = record;
    bad[256 + 10] = 127;
    assert!(parse(LogFamily::HwOs, &bad).is_err());
}
#[test]
fn pressure_units_require_explicit_choice() {
    let mut record = modern(0x24, false);
    record.truncate(256);
    let mut profile = vec![0, 0, 0, 10, 1, 6, 2, 1, 100, 0, 2, 200, 0, 0xfd, 0xfd];
    let length = profile.len() + 3;
    u24(&mut record, 9, length);
    u24(&mut profile, 0, length);
    record.extend(profile);
    assert!(matches!(
        parse(LogFamily::HwOs, &record),
        Err(Error::Unsupported(_))
    ));
    let options = ParseOptions {
        tank_pressure_unit: Some(PressureUnit::Decibar),
        ..ParseOptions::default()
    };
    let dive = parse_with_options(LogFamily::HwOs, &record, options).unwrap();
    assert_eq!(dive.samples[0].pressures[0].pressure.bar(), 20.0);
}
#[test]
fn unsupported_identification_falls_back_without_desynchronizing() {
    let mut steps = vec![
        fixed(0xbb, &[]),
        step(&[0x60], &[0x4d]),
        fixed(0x6a, &[0x13]),
        fixed(0x69, &[0; 64]),
        step(&[255], &[255]),
    ];
    let s = run(Session::open(
        Replay::new(std::mem::take(&mut steps)),
        NoDelay,
        Generation::HwOs,
    ))
    .unwrap();
    assert_eq!(s.identity().hardware, Some(0x13));
    run(s.close()).unwrap().finished();
}
struct Radio {
    events: VecDeque<Notification>,
    setup: Vec<&'static str>,
    grants: Vec<u8>,
    writes: Vec<Vec<u8>>,
}
impl Radio {
    fn new(events: Vec<Notification>) -> Self {
        Self {
            events: events.into(),
            setup: Vec::new(),
            grants: Vec::new(),
            writes: Vec::new(),
        }
    }
}
impl CreditLink for Radio {
    async fn subscribe_credits(&mut self, _: RadioProfile) -> Result<()> {
        self.setup.push("credits");
        Ok(())
    }
    async fn subscribe_data(&mut self, _: RadioProfile) -> Result<()> {
        self.setup.push("data");
        Ok(())
    }
    async fn grant_credits(&mut self, n: u8) -> Result<()> {
        self.grants.push(n);
        Ok(())
    }
    async fn write_data(&mut self, d: &[u8]) -> Result<()> {
        self.writes.push(d.to_vec());
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Notification> {
        self.events.pop_front().ok_or(Error::Timeout)
    }
}
#[test]
fn both_ble_profiles_order_subscriptions_and_gate_writes() {
    for profile in [RadioProfile::TerminalIo, RadioProfile::Ublox] {
        let radio = Radio::new(vec![
            Notification::Credits(2),
            Notification::Data(vec![1, 2, 3]),
        ]);
        let mut stream = run(CreditStream::open(radio, profile)).unwrap();
        run(stream.write(&[7; 25])).unwrap();
        let mut buf = [0; 8];
        assert_eq!(
            run(stream.read(&mut buf, Duration::from_secs(1))).unwrap(),
            3
        );
        assert_eq!(&buf[..3], [1, 2, 3]);
        let radio = stream.into_inner();
        assert_eq!(radio.setup, ["credits", "data"]);
        assert_eq!(radio.grants, [254]);
        assert_eq!(
            radio.writes.iter().map(Vec::len).collect::<Vec<_>>(),
            [20, 5]
        );
    }
}
#[test]
fn ble_refills_receive_credits_and_rejects_oversized_packets() {
    let radio = Radio::new((0..222).map(|_| Notification::Data(vec![1])).collect());
    let mut stream = run(CreditStream::open(radio, RadioProfile::TerminalIo)).unwrap();
    for _ in 0..222 {
        run(stream.read(&mut [0], Duration::from_secs(1))).unwrap();
    }
    assert_eq!(stream.into_inner().grants, [254, 222]);
    let mut stream = run(CreditStream::open(
        Radio::new(vec![Notification::Data(vec![1; 21])]),
        RadioProfile::Ublox,
    ))
    .unwrap();
    assert!(run(stream.read(&mut [0], Duration::from_secs(1))).is_err());
}

struct Channel {
    packets: VecDeque<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    capacity: usize,
}
impl Channel {
    fn new(packets: Vec<Vec<u8>>, capacity: usize) -> Self {
        Self {
            packets: packets.into(),
            writes: Vec::new(),
            capacity,
        }
    }
}
impl divecomputer::transport::PacketLink for Channel {
    fn max_packet_len(&self) -> usize {
        self.capacity
    }
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.writes.push(data.to_vec());
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        if let Some(packet) = self.packets.pop_front() {
            Ok(packet)
        } else {
            core::future::pending().await
        }
    }
    async fn purge(&mut self) -> Result<()> {
        self.packets.clear();
        Ok(())
    }
}
#[test]
fn subscribed_channels_share_credit_engine_and_preserve_unselected_packets() {
    let mut credits = Channel::new(vec![vec![2]], 1);
    let mut data = Channel::new(vec![vec![9, 8, 7]], 20);
    {
        let mut stream = run(CreditStream::from_subscribed_channels(
            &mut credits,
            &mut data,
        ))
        .unwrap();
        run(stream.write(&[7; 25])).unwrap();
        let mut buffer = [0; 2];
        assert_eq!(
            run(stream.read(&mut buffer, Duration::from_secs(1))).unwrap(),
            2
        );
        assert_eq!(buffer, [9, 8]);
        assert_eq!(
            run(stream.read(&mut buffer, Duration::from_secs(1))).unwrap(),
            1
        );
        assert_eq!(buffer[0], 7);
    }
    assert_eq!(credits.writes, [vec![254]]);
    assert_eq!(data.writes, [vec![7; 20], vec![7; 5]]);
    let mut credits = Channel::new(vec![vec![1, 2]], 1);
    let mut data = Channel::new(vec![], 20);
    let mut stream = run(CreditStream::from_subscribed_channels(
        &mut credits,
        &mut data,
    ))
    .unwrap();
    assert!(run(stream.write(&[1])).is_err());
    assert!(
        run(CreditStream::from_subscribed_channels(
            Channel::new(vec![], 1),
            Channel::new(vec![], 19)
        ))
        .is_err()
    );
}
