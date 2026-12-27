//! Synthetic specification-derived fixtures, not captures from physical devices.
//! Firmware is unspecified. See `src/uwatec_smart/README.md` for evidence limits.
#![cfg(feature = "uwatec-smart")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp,
    // Simulated transports have ready futures.
    clippy::unused_async_trait_impl,
    clippy::unwrap_used
)]
mod common;
use common::run;
use core::time::Duration;
use divecomputer::protocol::uwatec_smart::{
    self as smart, ClockCorrelation, CommandLink, GalileoSelection, Handshake, Irda, LegacyTime,
    Model, PacketRoute, Packets, ParseOptions, Serial, SerialChecksum, Session,
};
use divecomputer::{
    Error, Result,
    dive::{DiveMode, EventKind},
    transport::{ByteStream, Clock, PacketLink},
};
use std::collections::VecDeque;

struct Timer;
impl Clock for Timer {
    async fn sleep(&self, duration: Duration) {
        assert_eq!(duration, Duration::from_millis(800));
    }
}
fn dive(size: usize, ticks: u32, samples: &[u8]) -> Vec<u8> {
    let mut result = vec![0; size];
    result[..4].copy_from_slice(&[0xa5, 0xa5, 0x5a, 0x5a]);
    result[8..12].copy_from_slice(&ticks.to_le_bytes());
    result.extend_from_slice(samples);
    let length = u32::try_from(result.len()).unwrap_or_default();
    result[4..8].copy_from_slice(&length.to_le_bytes());
    result
}
fn parse(bytes: &[u8], code: u8) -> smart::ParsedDive {
    smart::parse(
        bytes,
        Model::from_code(code).unwrap(),
        ParseOptions::default(),
    )
    .unwrap()
}

#[test]
fn byte_table_worked_example() {
    let bytes = dive(
        152,
        0,
        &[0xf3, 0, 60, 0xf1, 1, 44, 25, 0x7f, 0xc2, 0xbf, 25],
    );
    let parsed = parse(&bytes, 0x15);
    let samples = &parsed.dive.samples;
    assert_eq!(samples.len(), 6);
    for (sample, (seconds, depth, temp)) in samples.iter().zip([
        (0, 0.0, 24.0),
        (4, 0.5, 24.0),
        (8, 0.48, 24.0),
        (12, 0.48, 24.0),
        (16, 0.48, 24.0),
        (20, 0.98, 23.6),
    ]) {
        assert_eq!(sample.time, Duration::from_secs(seconds));
        assert!((sample.depth.unwrap().metres() - depth).abs() < 1e-10);
        assert!((sample.temperature.unwrap().celsius() - temp).abs() < 1e-10);
    }
    assert_eq!(
        parsed
            .records
            .iter()
            .flat_map(|r| r.bytes.clone())
            .collect::<Vec<_>>(),
        bytes[152..]
    );
}
#[test]
fn unary_smart_pro_worked_example() {
    let bytes = dive(92, 200, &[0xfe, 0, 60, 0xfc, 1, 44, 5, 0xc2]);
    let parsed = parse(&bytes, 0x10);
    assert_eq!(parsed.dive.samples.len(), 4);
    assert_eq!(parsed.dive.samples[1].depth.unwrap().metres(), 0.1);
    assert_eq!(parsed.dive.samples[3].time, Duration::from_secs(12));
    assert!(parsed.dive.start.is_none());
}
#[test]
fn explicit_model_layouts_and_all_unary_tables() {
    for (code, size) in [
        (0x10, 92),
        (0x12, 108),
        (0x13, 116),
        (0x14, 100),
        (0x18, 132),
        (0x1c, 132),
        (0x11, 152),
        (0x19, 152),
        (0x15, 152),
        (0x20, 152),
        (0x22, 152),
        (0x24, 152),
        (0x26, 152),
        (0x17, 84),
        (0x25, 84),
        (0x28, 84),
        (0x31, 84),
        (0x32, 84),
        (0x34, 84),
        (0x42, 84),
        (0x50, 84),
        (0x51, 84),
    ] {
        let bytes = dive(size, 0, &[]);
        assert_eq!(parse(&bytes, code).raw_header.len(), size);
    }
    for code in [0, 0x16, 0x21, 0xff] {
        assert!(Model::from_code(code).is_err());
    }
    for code in [0x12, 0x13] {
        let bytes = dive(
            if code == 0x12 { 108 } else { 116 },
            0,
            &[0xff, 0x08, 0xfc, 0, 100, 1],
        );
        assert_eq!(parse(&bytes, code).dive.samples.len(), 2);
    }
    // U3 uses pressure before temperature; U4 swaps their absolute prefix positions.
    let com = dive(
        100,
        0,
        &[0xff, 0xc0, 0, 60, 0xff, 0x80, 3, 32, 0xff, 0, 1, 44, 0, 25],
    );
    let z = dive(
        132,
        0,
        &[0xff, 0x80, 0, 60, 0xff, 0xc0, 3, 32, 0xff, 0, 1, 44, 0, 25],
    );
    for bytes in [&com, &z] {
        let p = parse(bytes, if bytes.len() == com.len() { 0x14 } else { 0x18 });
        assert_eq!(p.dive.samples.len(), 2);
        assert_eq!(p.dive.samples[1].depth.unwrap().metres(), 0.5);
        assert_eq!(p.dive.samples[0].temperature.unwrap().celsius(), 24.0);
        assert_eq!(p.dive.samples[0].pressures[0].pressure.bar(), 200.0);
    }
}
#[test]
fn clock_correlation_and_header_timezone() {
    let bytes = dive(92, 198, &[]);
    let mut options = ParseOptions::default();
    options.legacy_time = LegacyTime::Correlated(ClockCorrelation {
        device_ticks: 200,
        host_unix_millis: 946_684_802_500,
        utc_offset_seconds: 3600,
    });
    let parsed = smart::parse(&bytes, Model::from_code(0x10).unwrap(), options).unwrap();
    assert_eq!(
        parsed.dive.start.unwrap().to_string(),
        "2000-01-01T01:00:01.5"
    );
    assert_eq!(parsed.dive.utc_offset, Some(3600));
    let mut bytes = dive(84, 3, &[]);
    bytes[16] = 0xfc;
    let parsed = parse(&bytes, 0x34);
    assert_eq!(
        parsed.dive.start.unwrap().to_string(),
        "1999-12-31T23:00:01.5"
    );
    assert_eq!(parsed.dive.utc_offset, Some(-3600));
}

#[test]
fn rejects_unrepresentable_utc_offsets() {
    for raw in [0x7f, 0x80] {
        let mut bytes = dive(84, 3, &[]);
        bytes[16] = raw;
        let error = smart::parse(
            &bytes,
            Model::from_code(0x34).unwrap(),
            ParseOptions::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("UTC offset range"));
    }
    for utc_offset_seconds in [i32::MIN, i32::MAX] {
        for legacy_time in [
            LegacyTime::Absolute { utc_offset_seconds },
            LegacyTime::Correlated(ClockCorrelation {
                device_ticks: 200,
                host_unix_millis: 946_684_802_500,
                utc_offset_seconds,
            }),
        ] {
            let mut options = ParseOptions::default();
            options.legacy_time = legacy_time;
            let error = smart::parse(
                &dive(92, 198, &[]),
                Model::from_code(0x10).unwrap(),
                options,
            )
            .unwrap_err();
            assert!(error.to_string().contains("UTC offset range"));
        }
    }
}
#[test]
fn galileo_ambiguity_and_settings_are_explicit() {
    let mut bytes = dive(84, 0, &[0xf1, 0, 0]);
    bytes[43] = 0x40;
    assert!(
        smart::parse(
            &bytes,
            Model::from_code(0x11).unwrap(),
            ParseOptions::default()
        )
        .is_err()
    );
    let mut options = ParseOptions::default();
    options.galileo = GalileoSelection::Bits6And7;
    assert_eq!(
        smart::parse(&bytes, Model::from_code(0x11).unwrap(), options)
            .unwrap()
            .dive
            .samples
            .len(),
        1
    );
    let mut bytes = dive(116, 0, &[0xfc, 0, 0, 1]);
    bytes[60..64].copy_from_slice(&0x200u32.to_le_bytes());
    assert_eq!(parse(&bytes, 0x13).dive.mode, Some(DiveMode::OpenCircuit));
    options.aladin_2g_freedive_bit = true;
    let parsed = smart::parse(&bytes, Model::from_code(0x13).unwrap(), options).unwrap();
    assert_eq!(parsed.dive.mode, Some(DiveMode::Freedive));
    assert_eq!(parsed.dive.samples[1].time, Duration::from_secs(1));
}
#[test]
fn gas_metadata_can_follow_samples_and_unknown_bytes_are_preserved() {
    let mut samples = vec![
        0xf4, 0x13, 0x20, 0xf1, 0, 100, 0xfb, 3, 0x99, 0x42, 0xfb, 16, 0x21,
    ];
    samples.extend_from_slice(&32u16.to_le_bytes());
    samples.extend_from_slice(&0u16.to_le_bytes());
    samples.extend_from_slice(&25600u16.to_le_bytes());
    samples.extend_from_slice(&12800u16.to_le_bytes());
    samples.extend_from_slice(&[0; 6]);
    let bytes = dive(84, 0, &samples);
    let parsed = parse(&bytes, 0x32);
    assert_eq!(parsed.dive.gas_mixes[0].oxygen.percent(), 32.0);
    assert_eq!(parsed.dive.tanks[0].gas_mix, Some(0));
    assert_eq!(parsed.dive.samples[0].pressures[0].pressure.bar(), 200.0);
    assert!(matches!(
        parsed.dive.events[0].kind,
        EventKind::GasSwitch { gas_mix: 0 }
    ));
    assert!(
        parsed
            .records
            .iter()
            .any(|r| r.bytes == [0xfb, 3, 0x99, 0x42])
    );
    assert_eq!(parsed.raw_header, bytes[..84]);
}
#[test]
fn malformed_inputs_and_sample_limits() {
    for samples in [
        &[0xf1][..],
        &[0xf1, 0][..],
        &[0xfc][..],
        &[0xfa, 0][..],
        &[0xfb, 0][..],
        &[0xfb, 16, 0x20][..],
    ] {
        assert!(
            smart::parse(
                &dive(84, 0, samples),
                Model::from_code(0x32).unwrap(),
                ParseOptions::default()
            )
            .is_err()
        );
    }
    let bytes = dive(84, 0, &[0xcf]);
    let mut options = ParseOptions::default();
    options.max_samples = 14;
    assert!(smart::parse(&bytes, Model::from_code(0x32).unwrap(), options).is_err());
    for bytes in [vec![], vec![0xa5; 20], dive(12, 0, &[])] {
        assert!(
            smart::parse(
                &bytes,
                Model::from_code(0x10).unwrap(),
                ParseOptions::default()
            )
            .is_err()
        );
    }
    let valid = dive(84, 0, &[0xf3, 0, 60, 0xf1, 0, 100]);
    for length in 0..valid.len() {
        assert!(
            smart::parse(
                &valid[..length],
                Model::from_code(0x32).unwrap(),
                ParseOptions::default()
            )
            .is_err()
        );
    }
    for samples in [&[0xff, 0xff][..], &[0xff, 0xf0][..]] {
        assert!(
            smart::parse(
                &dive(92, 0, samples),
                Model::from_code(0x10).unwrap(),
                ParseOptions::default()
            )
            .is_err()
        );
    }
}

type Exchange = (Vec<u8>, Vec<u8>);
struct Stream {
    exchanges: VecDeque<Exchange>,
    input: VecDeque<u8>,
}
impl Stream {
    fn new(exchanges: Vec<Exchange>) -> Self {
        Self {
            exchanges: exchanges.into(),
            input: VecDeque::new(),
        }
    }
}
impl ByteStream for Stream {
    async fn purge(&mut self) -> Result<()> {
        self.input.clear();
        Ok(())
    }
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let (expected, response) = self.exchanges.pop_front().ok_or(Error::Disconnected)?;
        assert_eq!(bytes, expected);
        assert!(self.input.is_empty());
        self.input.extend(response);
        Ok(())
    }
    async fn read(&mut self, bytes: &mut [u8], _: Duration) -> Result<usize> {
        Ok(common::drain(&mut self.input, bytes, 3))
    }
}
fn identify(handshake: bool) -> Vec<Exchange> {
    let mut list = vec![];
    if handshake {
        list.extend([
            (vec![0x1b], vec![1]),
            (vec![0x1c, 0x10, 0x27, 0, 0], vec![1]),
        ]);
    }
    list.extend([
        (vec![0x10], vec![0x32]),
        (vec![0x14], 42u32.to_le_bytes().to_vec()),
        (vec![0x1a], 200u32.to_le_bytes().to_vec()),
    ]);
    list
}
fn request(command: u8, since: u32) -> Vec<u8> {
    let mut r = vec![command];
    r.extend_from_slice(&since.to_le_bytes());
    r.extend_from_slice(&[0x10, 0x27, 0, 0]);
    r
}
#[test]
fn irda_full_download_then_incremental_empty() {
    let a = dive(84, 100, &[0xf1, 0, 0]);
    let b = dive(84, 200, &[0xf1, 0, 0]);
    let blob = [a, b].concat();
    let length = u32::try_from(blob.len()).unwrap();
    let mut exchanges = identify(true);
    exchanges.push((request(0xc6, 0), length.to_le_bytes().to_vec()));
    exchanges.push((
        request(0xc4, 0),
        [(length + 4).to_le_bytes().to_vec(), blob].concat(),
    ));
    exchanges.push((request(0xc6, 200), 0u32.to_le_bytes().to_vec()));
    let mut session = Session::new(Irda(Stream::new(exchanges)));
    let id = run(session.identify(&Timer, Handshake::Required)).unwrap();
    assert_eq!(id.serial, 42);
    assert_eq!(id.clock_ticks, 200);
    let dives =
        common::collected!(|sink| run(session.download(1000, None, || false, sink))).unwrap();
    assert_eq!(dives.len(), 2);
    assert_eq!(dives[0].fingerprint(), 200u32.to_le_bytes());
    assert_eq!(
        common::collected!(|sink| run(session.download(
            1000,
            Some(&200u32.to_le_bytes()),
            || false,
            sink
        )))
        .unwrap(),
        Vec::<divecomputer::dive::RawDive>::new()
    );
    assert!(session.into_inner().0.exchanges.is_empty());
}
#[test]
fn download_mismatch_poisons_and_allocation_limit_precedes_bulk() {
    for limit in [10, 100] {
        let mut exchanges = identify(true);
        exchanges.push((request(0xc6, 0), 20u32.to_le_bytes().to_vec()));
        if limit == 100 {
            exchanges.push((request(0xc4, 0), 20u32.to_le_bytes().to_vec()));
        }
        let mut session = Session::new(Irda(Stream::new(exchanges)));
        run(session.identify(&Timer, Handshake::Required)).unwrap();
        assert!(
            common::collected!(|sink| run(session.download(limit, None, || false, sink))).is_err()
        );
        assert!(
            common::collected!(|sink| run(session.download(limit, None, || false, sink))).is_err()
        );
        assert!(session.into_inner().0.exchanges.is_empty());
    }
    let mut blob = dive(84, 100, &[]);
    blob.extend(dive(84, 200, &[]));
    let extracted = smart::extract(&blob, 100).unwrap();
    assert_eq!(extracted.len(), 1);
    assert_eq!(extracted[0].fingerprint(), 200u32.to_le_bytes());
    blob.push(0);
    assert!(smart::extract(&blob, 0).is_err());
    let mut invalid = dive(12, 0, &[]);
    invalid[4..8].copy_from_slice(&0u32.to_le_bytes());
    assert!(smart::extract(&invalid, 0).is_err());
}
struct PacketsReplay {
    sent: Vec<Vec<u8>>,
    input: VecDeque<Vec<u8>>,
}
impl PacketLink for PacketsReplay {
    fn max_packet_len(&self) -> usize {
        64
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.sent.push(packet.to_vec());
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.input.pop_front().ok_or(Error::Disconnected)
    }
}
#[test]
fn ble_sequence_header_is_not_a_length_and_reads_retain_excess() {
    let backend = PacketsReplay {
        sent: vec![],
        input: vec![vec![0xf7, 1, 2, 3], vec![0x14, 4, 5]].into(),
    };
    let mut link = Packets::new(backend, PacketRoute::Ble);
    run(link.prepare(&Timer)).unwrap();
    run(link.command(&[0xc4, 0, 0, 0, 0, 0x10, 0x27, 0, 0])).unwrap();
    assert_eq!(run(link.read(2)).unwrap(), [1, 2]);
    assert_eq!(run(link.read(3)).unwrap(), [3, 4, 5]);
    assert_eq!(
        link.into_inner().sent[0],
        [9, 0xc4, 0, 0, 0, 0, 0x10, 0x27, 0, 0]
    );
    for packet in [vec![], vec![0], vec![0; 21]] {
        let mut link = Packets::new(
            PacketsReplay {
                sent: vec![],
                input: vec![packet].into(),
            },
            PacketRoute::Ble,
        );
        assert!(run(link.read(1)).is_err());
    }
}
#[test]
fn hid_lengths_and_padding() {
    let mut report = vec![0xee; 64];
    report[..4].copy_from_slice(&[3, 10, 20, 30]);
    let backend = PacketsReplay {
        sent: vec![],
        input: vec![report].into(),
    };
    let mut link = Packets::new(backend, PacketRoute::Hid);
    run(link.command(&[0x10])).unwrap();
    assert_eq!(run(link.read(3)).unwrap(), [10, 20, 30]);
    link.finish_response().unwrap();
    let backend = link.into_inner();
    assert_eq!(backend.sent[0].len(), 32);
    assert_eq!(&backend.sent[0][..2], &[1, 0x10]);
    assert!(backend.sent[0][2..].iter().all(|b| *b == 0));
    for packet in [vec![64; 64], vec![1, 0x32], vec![0; 64]] {
        let mut link = Packets::new(
            PacketsReplay {
                sent: vec![],
                input: vec![packet].into(),
            },
            PacketRoute::Hid,
        );
        assert!(run(link.read(1)).is_err());
    }
}
#[test]
fn serial_echo_and_both_checksum_variants() {
    let frame = vec![
        0xff, 0xff, 0xff, 0xa6, 0x59, 0xbd, 0xc2, 1, 0, 0, 0, 0x10, 0x11,
    ];
    for checksum in [0x20, 0x31] {
        let mut response = frame.clone();
        response.extend_from_slice(&[0x11, 2, 0, 0, 0, 0x10, 0x32, checksum]);
        let mut link = Serial::new(
            Stream::new(vec![(frame.clone(), response)]),
            SerialChecksum::Either,
        );
        run(link.command(&[0x10])).unwrap();
        assert_eq!(run(link.read(1)).unwrap(), [0x32]);
    }
    let mut response = frame.clone();
    response.extend_from_slice(&[0x11, 2, 0, 0, 0, 0x10, 0x32, 0xff]);
    let mut link = Serial::new(Stream::new(vec![(frame, response)]), SerialChecksum::Either);
    run(link.command(&[0x10])).unwrap();
    assert!(run(link.read(1)).is_err());
}

#[test]
fn routes_reject_incorrect_startup_before_writing() {
    let mut irda = Session::new(Irda(Stream::new(vec![])));
    assert!(run(irda.identify(&Timer, Handshake::Skip)).is_err());
    let backend = PacketsReplay {
        sent: vec![],
        input: VecDeque::new(),
    };
    let mut ble = Session::new(Packets::new(backend, PacketRoute::Ble));
    assert!(run(ble.identify(&Timer, Handshake::Required)).is_err());
    assert_eq!(ble.into_inner().into_inner().sent, Vec::<Vec<u8>>::new());
}

#[test]
fn ble_identification_and_coalesced_bulk_replay() {
    // Each packet's first byte is deliberately not its payload length.
    let bytes = dive(84, 100, &[0xf1, 0, 0]);
    let length = u32::try_from(bytes.len()).unwrap();
    let mut bulk = (length + 4).to_le_bytes().to_vec();
    bulk.extend_from_slice(&bytes);
    let mut packets = vec![
        vec![0xf7, 0x34],
        vec![0x14, 42, 0, 0, 0],
        vec![0x27, 200, 0, 0, 0],
        vec![0x3a, length.to_le_bytes()[0], 0, 0, 0],
    ];
    for chunk in bulk.chunks(19) {
        let mut packet = vec![0xf7];
        packet.extend_from_slice(chunk);
        packets.push(packet);
    }
    let backend = PacketsReplay {
        sent: vec![],
        input: packets.into(),
    };
    let mut session = Session::new(Packets::new(backend, PacketRoute::Ble));
    assert_eq!(
        run(session.identify(&Timer, Handshake::Skip))
            .unwrap()
            .model
            .code(),
        0x34
    );
    assert_eq!(
        common::collected!(|sink| run(session.download(1000, None, || false, sink))).unwrap()[0]
            .data(),
        bytes
    );
    let backend = session.into_inner().into_inner();
    assert!(backend.input.is_empty());
    assert_eq!(
        backend.sent.iter().map(|p| p[1]).collect::<Vec<_>>(),
        [0x10, 0x14, 0x1a, 0xc6, 0xc4]
    );
}

#[test]
fn unary_signed_extended_records_and_smart_com_prefix_bound() {
    // U1: reference, 11-bit depth -1, 10-bit temperature -1, depth +1.
    let bytes = dive(
        92,
        0,
        &[0xfe, 0, 60, 0xfc, 1, 44, 0xf7, 0xff, 0xfb, 0xff, 1],
    );
    let parsed = parse(&bytes, 0x10);
    assert_eq!(parsed.dive.samples.len(), 3);
    assert_eq!(parsed.dive.samples[1].depth.unwrap().metres(), -0.02);
    assert_eq!(parsed.dive.samples[2].temperature.unwrap().celsius(), 23.6);
    assert!(parsed.dive.samples[0].gas_time_remaining.is_none());
    // n=12 and n=13 belong exclusively to U4, never U3.
    for prefix in [0xf0, 0xf8] {
        let bytes = dive(100, 0, &[0xff, prefix, 0, 1]);
        assert!(
            smart::parse(
                &bytes,
                Model::from_code(0x14).unwrap(),
                ParseOptions::default()
            )
            .is_err()
        );
    }
}

#[test]
fn header_units_slot_widths_and_tank_order() {
    let mut bytes = dive(152, 0, &[0xf1, 0, 100, 25]);
    bytes[22..24].copy_from_slice(&3075u16.to_le_bytes());
    bytes[26..28].copy_from_slice(&42u16.to_le_bytes());
    bytes[28..30].copy_from_slice(&250i16.to_le_bytes());
    bytes[30..32].copy_from_slice(&(-35i16).to_le_bytes());
    bytes[44..46].copy_from_slice(&32u16.to_le_bytes());
    bytes[50..52].copy_from_slice(&12800u16.to_le_bytes());
    bytes[56..58].copy_from_slice(&25600u16.to_le_bytes());
    bytes[92..96].copy_from_slice(&0x0010_0000_u32.to_le_bytes());
    let parsed = parse(&bytes, 0x15);
    assert_eq!(parsed.dive.max_depth.unwrap().metres(), 30.0);
    assert_eq!(parsed.dive.duration, Some(Duration::from_secs(2520)));
    assert_eq!(parsed.dive.min_temperature.unwrap().celsius(), -3.5);
    assert_eq!(parsed.dive.max_temperature.unwrap().celsius(), 25.0);
    assert_eq!(parsed.dive.gas_mixes[0].oxygen.percent(), 32.0);
    assert_eq!(parsed.dive.tanks[0].begin_pressure.unwrap().bar(), 200.0);
    assert_eq!(parsed.dive.tanks[0].end_pressure.unwrap().bar(), 100.0);
    assert!((parsed.dive.samples[1].depth.unwrap().metres() - 50.0 / 102.5).abs() < 1e-10);
    let mut bytes = dive(116, 0, &[]);
    bytes[34..37].copy_from_slice(&[21, 32, 50]);
    assert_eq!(
        parse(&bytes, 0x13)
            .dive
            .gas_mixes
            .iter()
            .map(|g| g.oxygen.percent())
            .collect::<Vec<_>>(),
        [21.0, 32.0, 50.0]
    );
    bytes[34] = 101;
    assert!(
        smart::parse(
            &bytes,
            Model::from_code(0x13).unwrap(),
            ParseOptions::default()
        )
        .is_err()
    );
}

#[test]
fn smart_tec_multiple_tanks_and_remaining_bottom_time() {
    let bytes = dive(
        132,
        0,
        &[
            0xff, 0xe0, 3, 32, 0xff, 0xf8, 12, 0xff, 0, 1, 44, 0xff, 0xf0, 2, 88, 0, 1,
        ],
    );
    let parsed = parse(&bytes, 0x18);
    assert_eq!(parsed.dive.samples.len(), 2);
    assert_eq!(parsed.dive.samples[0].pressures[0].pressure.bar(), 200.0);
    assert_eq!(parsed.dive.samples[1].pressures[0].pressure.bar(), 150.0);
    assert_ne!(
        parsed.dive.samples[0].pressures[0].tank,
        parsed.dive.samples[1].pressures[0].tank
    );
    assert_eq!(
        parsed.dive.samples[0].gas_time_remaining,
        Some(Duration::from_secs(720))
    );
}

fn packet_payload(route: PacketRoute, payload: &[u8]) -> Vec<Vec<u8>> {
    let capacity = if route == PacketRoute::Ble { 19 } else { 63 };
    payload
        .chunks(capacity)
        .map(|chunk| {
            let mut packet = vec![if route == PacketRoute::Ble {
                0xf7
            } else {
                u8::try_from(chunk.len()).unwrap()
            }];
            packet.extend_from_slice(chunk);
            if route == PacketRoute::Hid {
                packet.resize(64, 0xee);
            }
            packet
        })
        .collect()
}

#[test]
fn packet_response_overflow_fails_current_operation_and_poisons_session() {
    for route in [PacketRoute::Ble, PacketRoute::Hid] {
        // Check the final identification response, empty C6, and final C4 payload.
        for stage in [0, 1, 2] {
            let mut responses: Vec<Vec<u8>> = identify(false)
                .into_iter()
                .map(|(_, response)| response)
                .collect();
            if stage == 1 {
                responses.push(0u32.to_le_bytes().to_vec());
            } else if stage == 2 {
                let blob = dive(84, 100, &[]);
                let length = u32::try_from(blob.len()).unwrap();
                responses.push(length.to_le_bytes().to_vec());
                responses.push([(length + 4).to_le_bytes().to_vec(), blob].concat());
            }
            responses.last_mut().unwrap().push(0xaa);
            let backend = PacketsReplay {
                sent: vec![],
                input: responses
                    .iter()
                    .flat_map(|r| packet_payload(route, r))
                    .collect(),
            };
            let mut session = Session::new(Packets::new(backend, route));
            let identified = run(session.identify(&Timer, Handshake::Skip));
            if stage == 0 {
                assert!(identified.is_err());
            } else {
                identified.unwrap();
                assert!(
                    common::collected!(|sink| run(session.download(1000, None, || false, sink)))
                        .is_err()
                );
            }
            assert!(
                common::collected!(|sink| run(session.download(1000, None, || false, sink)))
                    .is_err()
            );
            let backend = session.into_inner().into_inner();
            assert!(backend.input.is_empty());
            assert_eq!(backend.sent.len(), 3 + stage);
        }
    }
}

fn serial_exchange(command: &[u8], payload: &[u8]) -> Exchange {
    let mut frame = vec![0xff, 0xff, 0xff, 0xa6, 0x59, 0xbd, 0xc2];
    frame.extend_from_slice(&u32::try_from(command.len()).unwrap().to_le_bytes());
    frame.extend_from_slice(command);
    frame.push(frame[7..].iter().fold(0, |a, b| a ^ b));
    let mut response = frame.clone();
    response.push(0x11);
    let mut packet = u32::try_from(payload.len() + 1)
        .unwrap()
        .to_le_bytes()
        .to_vec();
    packet.push(command[0]);
    packet.extend_from_slice(payload);
    packet.push(packet.iter().fold(0, |a, b| a ^ b));
    response.extend(packet);
    (frame, response)
}

#[test]
fn serial_bulk_completion_allows_coalescing_and_rejects_excess_payload() {
    for extra in [false, true] {
        let blob = dive(84, 100, &[]);
        let length = u32::try_from(blob.len()).unwrap();
        let mut bulk = [(length + 4).to_le_bytes().to_vec(), blob.clone()].concat();
        if extra {
            bulk.push(0xaa);
        }
        let mut exchanges: Vec<_> = identify(false)
            .iter()
            .map(|(command, payload)| serial_exchange(command, payload))
            .collect();
        exchanges.push(serial_exchange(&request(0xc6, 0), &length.to_le_bytes()));
        exchanges.push(serial_exchange(&request(0xc4, 0), &bulk));
        let mut session = Session::new(Serial::new(
            Stream::new(exchanges),
            SerialChecksum::PacketOnly,
        ));
        run(session.identify(&Timer, Handshake::Skip)).unwrap();
        let result = common::collected!(|sink| run(session.download(1000, None, || false, sink)));
        if extra {
            assert!(result.is_err());
            assert!(
                common::collected!(|sink| run(session.download(1000, None, || false, sink)))
                    .is_err()
            );
        } else {
            assert_eq!(result.unwrap()[0].data(), blob);
        }
        assert!(session.into_inner().into_inner().exchanges.is_empty());
    }
}

#[test]
fn byte_heart_rate_absolute_and_signed_deltas_reach_common_samples() {
    let bytes = dive(152, 0, &[0xf7, 75, 0, 0xd1, 0, 0xdf, 0, 0xf7, 0, 0]);
    let parsed = parse(&bytes, 0x15);
    let rates: Vec<_> = parsed
        .dive
        .samples
        .iter()
        .map(|sample| {
            sample
                .heart_rate
                .map(divecomputer::units::HeartRate::beats_per_minute)
        })
        .collect();
    assert_eq!(rates, [Some(75), Some(76), Some(75), None]);
    for samples in [&[0xdf, 0][..], &[0xf7, 255, 0xd1, 0][..]] {
        assert!(
            smart::parse(
                &dive(152, 0, samples),
                Model::from_code(0x15).unwrap(),
                ParseOptions::default()
            )
            .is_err()
        );
    }
}
