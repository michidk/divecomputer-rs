//! Deterministic synthetic replays derived from the published protocol facts.
//! These are simulated i770R exchanges, not recordings or hardware validation.
#![cfg(feature = "pelagic-atom2")]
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
use common::{NoDelay, run};
use divecomputer::DownloadOutcome;
use divecomputer::protocol::pelagic_atom2::{
    Atom2, Atom2Link, BleLink, Model, SerialLink, parse, parse_with_year,
};
use divecomputer::{
    Error, Result,
    dive::RawDive,
    transport::{ByteStream, Clock, PacketLink},
};
use std::{collections::VecDeque, ops::ControlFlow, time::Duration};

fn sum8(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |sum, &byte| sum.wrapping_add(byte))
}
fn sum16(data: &[u8]) -> u16 {
    data.iter()
        .fold(0u16, |sum, &byte| sum.wrapping_add(u16::from(byte)))
}
fn reply(data: &[u8], wide: bool) -> Vec<u8> {
    let mut result = vec![0x5A];
    result.extend(data);
    if wide {
        result.extend(sum16(data).to_le_bytes());
    } else {
        result.push(sum8(data));
    }
    result
}
fn record(day: u8) -> Vec<u8> {
    let mut data = vec![0; 128];
    data[0] = 0x25;
    data[1] = 0x89; // 21:25.
    data[8] = 11;
    data[9] = day;
    data[10] = 26;
    data[0x1F] = 0;
    data[0x18] = 0x80;
    for (i, oxygen) in [21, 32, 50, 100].into_iter().enumerate() {
        data[0x30 + i * 2] = oxygen;
    }
    data[74..76].copy_from_slice(&3000u16.to_le_bytes());
    data[79] = 77;
    for (i, sample) in data[80..112].chunks_mut(16).enumerate() {
        sample[0] = 1;
        sample[2..4].copy_from_slice(&((i as u16 + 1) * 160).to_le_bytes());
        sample[4..6].copy_from_slice(&(2900u16 - i as u16 * 100).to_le_bytes());
        sample[6..8].copy_from_slice(&20u16.to_le_bytes());
        sample[8..10].copy_from_slice(&40u16.to_le_bytes());
        sample[11] = 68;
    }
    data[112..114].copy_from_slice(&12u16.to_le_bytes());
    data[116..118].copy_from_slice(&320u16.to_le_bytes());
    data[118] = 60;
    data
}

#[derive(Default)]
struct Simulated {
    memory: Vec<u8>,
    requests: Vec<Vec<u8>>,
    pending: VecDeque<u8>,
    corrupt: usize,
    nak_access: bool,
    oversized_version: bool,
    closed: bool,
    version: Option<[u8; 16]>,
}
impl Simulated {
    fn new(wrapped: bool) -> Self {
        let mut device = Self {
            memory: vec![0xFF; 0x0064_0000],
            ..Self::default()
        };
        device.memory[8..10].copy_from_slice(&0x4651u16.to_be_bytes());
        device.memory[10..13].copy_from_slice(&[0, 0x11, 0x24]);
        let entries: Vec<u32> = if wrapped {
            vec![0xFFE0, 0xFFF0, 0x2000]
        } else {
            vec![0x2000, 0x2010, 0x2020]
        };
        device.memory[0x44..0x46].copy_from_slice(&(entries[0] as u16).to_le_bytes());
        device.memory[0x46..0x48].copy_from_slice(&(entries[2] as u16).to_le_bytes());
        for (index, address) in entries.into_iter().enumerate() {
            let mut data = record(index as u8 + 1);
            let page = if wrapped {
                0x5FFB + index as u16 * 2
            } else {
                index as u16 * 2
            };
            // Each profile allocation includes a second 256-byte padding page.
            data[4..6].copy_from_slice(&page.to_le_bytes());
            let last = if page == 0x5FFF { 0 } else { page + 1 };
            data[6..8].copy_from_slice(&last.to_le_bytes());
            data[12..14].copy_from_slice(&6u16.to_le_bytes()); // 7*16 profile bytes.
            device.memory[address as usize..address as usize + 16].copy_from_slice(&data[..16]);
            let profile = 0x40000 + page as usize * 256;
            device.memory[profile..profile + 112].copy_from_slice(&data[16..]);
        }
        device
    }
    fn respond(&mut self, command: &[u8]) -> Vec<u8> {
        self.requests.push(command.to_vec());
        let mut response = match command {
            [0x84] => {
                let mut version = self.version.unwrap_or(*b"AQUA770R 10 0000").to_vec();
                if self.oversized_version {
                    version.resize(256, 0xA7);
                }
                reply(&version, false)
            }
            [0xE5, tail @ ..] => {
                assert_eq!(tail, [0, 0, 1, 1, 2, 4, 0, 0, 8]);
                vec![if self.nak_access { 0xA5 } else { 0x5A }]
            }
            [0xb1, hi, lo] => {
                let address = usize::from(u16::from_be_bytes([*hi, *lo])) * 16;
                reply(&self.memory[address..address + 16], false)
            }
            [cmd @ (0xB8 | 0xF6), hi, lo] => {
                let page = usize::from(u16::from_be_bytes([*hi, *lo]));
                let address = if *cmd == 0xF6 {
                    0x40000 + page * 256
                } else {
                    page * 16
                };
                reply(&self.memory[address..address + 256], true)
            }
            [0x6A, 5, 0xA5, 0] => {
                self.closed = true;
                vec![0xA5]
            }
            other => panic!("unexpected request {other:02X?}"),
        };
        if self.corrupt != 0 && response.len() > 1 {
            self.corrupt -= 1;
            *response.last_mut().unwrap() ^= 1;
        }
        response
    }
}
impl ByteStream for Simulated {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        if self.pending.is_empty() {
            return Err(Error::Timeout);
        }
        Ok(common::drain(&mut self.pending, buffer, 7))
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let response = self.respond(data);
        self.pending.extend(response);
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        Ok(())
    }
}
struct BleDevice {
    device: Simulated,
    packets: VecDeque<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    malformed: Option<usize>,
}
impl BleDevice {
    fn new(device: Simulated) -> Self {
        Self {
            device,
            packets: VecDeque::new(),
            writes: Vec::new(),
            malformed: None,
        }
    }
}
impl PacketLink for BleDevice {
    fn max_packet_len(&self) -> usize {
        20
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.writes.push(packet.to_vec());
        assert_eq!(packet[0], 0xCD);
        assert_eq!(packet[1], 0x40);
        let response = self.device.respond(&packet[4..]);
        let chunks = response.len().div_ceil(16);
        for (i, data) in response.chunks(16).enumerate() {
            let mut notification = vec![
                0xCD,
                0xC0 | i as u8 | if i + 1 < chunks { 0x20 } else { 0 },
                packet[2],
                data.len() as u8,
            ];
            notification.extend(data);
            if let Some(offset) = self.malformed {
                notification[offset] ^= 1;
            }
            self.packets.push_back(notification);
        }
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.packets.pop_front().ok_or(Error::Timeout)
    }
    async fn purge(&mut self) -> Result<()> {
        self.packets.clear();
        Ok(())
    }
}
fn download(wrapped: bool, fingerprint: Option<&[u8]>, limit: usize) -> (Vec<RawDive>, Simulated) {
    run(async {
        let mut session = Atom2::connect(SerialLink::new(Simulated::new(wrapped)), NoDelay, None)
            .await
            .unwrap();
        let identity = session.identify().await.unwrap();
        assert_eq!(identity.model(), Model::I770R);
        assert_eq!(identity.serial(), "001124");
        assert_eq!(identity.version(), b"AQUA770R 10 0000");
        let mut dives = vec![];
        session
            .download(
                &identity,
                fingerprint,
                || false,
                |dive| {
                    dives.push(dive);
                    if dives.len() >= limit {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                },
            )
            .await
            .unwrap();
        (dives, session.close().await.unwrap().into_inner())
    })
}
#[test]
fn replays_serial_newest_first_and_caches_logbook_blocks() {
    let (dives, device) = download(false, None, usize::MAX);
    assert!(device.closed);
    assert_eq!(dives.len(), 3);
    assert_eq!(
        dives.iter().map(|dive| dive.data()[9]).collect::<Vec<_>>(),
        [3, 2, 1]
    );
    assert!(
        dives
            .iter()
            .all(|dive| dive.data().len() == 128 && dive.fingerprint() == &dive.data()[..16])
    );
    assert_eq!(
        device
            .requests
            .iter()
            .filter(|cmd| cmd.starts_with(&[0xB8, 2, 0]))
            .count(),
        1
    );
    assert_eq!(
        device.requests.iter().filter(|cmd| cmd[0] == 0xF6).count(),
        3
    );
    let parsed = parse(dives[0].data(), Model::I770R).unwrap();
    assert_eq!(parsed.samples.len(), 2);
}
#[test]
fn incremental_fingerprint_excludes_match_and_older_dives() {
    let (all, _) = download(false, None, usize::MAX);
    let (new, device) = download(false, Some(all[1].fingerprint()), usize::MAX);
    assert_eq!(new, all[..1]);
    assert_eq!(
        device.requests.iter().filter(|cmd| cmd[0] == 0xF6).count(),
        1
    );
    let (none, device) = download(false, Some(all[0].fingerprint()), usize::MAX);
    assert_eq!(none, [] as [RawDive; 0]);
    assert!(!device.requests.iter().any(|cmd| cmd[0] == 0xF6));
}
#[test]
fn walks_logbook_wrap_and_profile_high_end() {
    let (dives, device) = download(true, None, usize::MAX);
    assert_eq!(
        dives.iter().map(|dive| dive.data()[9]).collect::<Vec<_>>(),
        [3, 2, 1]
    );
    assert!(device.requests.contains(&vec![0xF6, 0x5F, 0xFF]));
}
#[test]
fn consumer_break_avoids_older_profile_reads() {
    let (dives, device) = download(false, None, 1);
    assert_eq!(dives.len(), 1);
    assert_eq!(
        device.requests.iter().filter(|cmd| cmd[0] == 0xF6).count(),
        1
    );
}
#[test]
fn cancellation_before_io_and_during_profile_keeps_close_available() {
    run(async {
        for cancel_at in [0, 5, 9] {
            let mut session = Atom2::connect(SerialLink::new(Simulated::new(false)), NoDelay, None)
                .await
                .unwrap();
            let id = session.identify().await.unwrap();
            let mut calls = 0;
            let result = session
                .download(
                    &id,
                    None,
                    || {
                        calls += 1;
                        calls > cancel_at
                    },
                    |_| ControlFlow::Continue(()),
                )
                .await
                .unwrap();
            assert_eq!(result, DownloadOutcome::Cancelled);
            assert!(session.close().await.unwrap().into_inner().closed);
        }
    });
}
#[test]
fn replays_ble_handshake_oversized_version_and_nak_access() {
    run(async {
        for nak_access in [false, true] {
            let mut device = Simulated::new(false);
            device.nak_access = nak_access;
            device.oversized_version = true;
            let mut session = Atom2::connect(
                BleLink::new(BleDevice::new(device)),
                NoDelay,
                Some("fq001124"),
            )
            .await
            .unwrap();
            let id = session.identify().await.unwrap();
            let mut count = 0;
            session
                .download(
                    &id,
                    None,
                    || false,
                    |_| {
                        count += 1;
                        ControlFlow::Continue(())
                    },
                )
                .await
                .unwrap();
            assert_eq!(count, 3);
            let ble = session.close().await.unwrap().into_inner();
            assert_eq!(ble.writes[0], [0xCD, 0x40, 0, 1, 0x84]);
            assert_eq!(
                ble.writes[1],
                [0xCD, 0x40, 1, 10, 0xE5, 0, 0, 1, 1, 2, 4, 0, 0, 8]
            );
            assert!(ble.device.closed);
        }
    });
}
#[test]
fn retries_bad_checksums_and_rejects_exhausted_retries() {
    run(async {
        for corrupt in [1, 3] {
            let mut device = Simulated::new(false);
            device.corrupt = corrupt;
            let mut session = Atom2::connect(SerialLink::new(device), NoDelay, None)
                .await
                .unwrap();
            assert_eq!(session.identify().await.is_ok(), corrupt == 1);
            assert!(session.close().await.unwrap().into_inner().closed);
        }
    });
}
#[test]
fn rejects_ble_header_magic_index_sequence_and_length() {
    run(async {
        for offset in 0..4 {
            let mut ble = BleDevice::new(Simulated::new(false));
            ble.malformed = Some(offset);
            let mut link = BleLink::new(ble);
            assert!(link.exchange(&[0x84], 18).await.is_err());
        }
    });
}
#[test]
fn rejects_bad_names_before_any_device_io() {
    run(async {
        for name in [
            "FQ",
            "FQ00112X",
            "FQ00112",
            "FQ0011240",
            "ZZ001124",
            "éQ001124",
        ] {
            assert!(
                Atom2::connect(SerialLink::new(Simulated::new(false)), NoDelay, Some(name))
                    .await
                    .is_err()
            );
        }
    });
}
#[test]
fn rejects_malformed_pointers_and_fingerprint_lengths() {
    run(async {
        let mut device = Simulated::new(false);
        device.memory[0x46..0x48].copy_from_slice(&0x1000u16.to_le_bytes());
        let mut session = Atom2::connect(SerialLink::new(device), NoDelay, None)
            .await
            .unwrap();
        let id = session.identify().await.unwrap();
        assert!(
            session
                .download(&id, Some(&[0; 8]), || false, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        assert!(
            session
                .download(&id, None, || false, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        assert!(session.close().await.unwrap().into_inner().closed);
    });
}
#[test]
fn parses_i770r_header_samples_footer_and_units() {
    let dive = parse(&record(3), Model::I770R).unwrap();
    assert_eq!(dive.start.unwrap().to_string(), "2026-11-03T21:25:00");
    assert_eq!(dive.duration, Some(Duration::from_secs(720)));
    assert!((dive.max_depth.unwrap().metres() - 6.096).abs() < 1e-8);
    assert!((dive.min_temperature.unwrap().celsius() - 15.555_555_555_6).abs() < 1e-8);
    assert_eq!(
        dive.gas_mixes
            .iter()
            .map(|gas| gas.oxygen.percent())
            .collect::<Vec<_>>(),
        [21., 32., 50., 100.]
    );
    assert_eq!(dive.samples[1].time, Duration::from_secs(4));
    assert!((dive.samples[0].pressures[0].pressure.bar() - 199.947_961_41).abs() < 1e-6);
    assert_eq!(dive.samples[0].temperature.unwrap().celsius(), 20.0);
    assert_eq!(
        dive.samples[0].gas_time_remaining,
        Some(Duration::from_secs(2400))
    );
}
#[test]
fn parser_rejects_truncation_invalid_calendar_bcd_gas_and_partial_sample() {
    let data = record(3);
    for size in 0..96 {
        assert!(parse(&data[..size], Model::I770R).is_err());
    }
    for (offset, value) in [(0, 0x6A), (1, 0x19), (8, 13), (9, 32), (0x30, 101)] {
        let mut invalid = data.clone();
        invalid[offset] = value;
        assert!(parse(&invalid, Model::I770R).is_err());
    }
    let mut partial = data.clone();
    partial.insert(90, 1);
    assert!(parse(&partial, Model::I770R).is_err());
    assert!(parse_with_year(&data, Model::I770R, 2000).is_err());
    let mut old = data;
    old[10] = 8;
    assert_eq!(
        parse_with_year(&old, Model::I770R, 2026)
            .unwrap()
            .start
            .unwrap()
            .year(),
        2018
    );
}
#[test]
fn surface_tank_switch_deco_and_padding_records_do_not_advance_regular_time() {
    let mut data = record(3);
    let mut surface = vec![0; 16];
    surface[0] = 0xBB;
    surface[2] = 0x06;
    let mut switch = vec![0; 16];
    switch[0] = 0xAA;
    switch[1] = 2;
    switch[4..6].copy_from_slice(&1500u16.to_be_bytes());
    data.splice(
        80..80,
        [surface, switch, vec![0; 16], vec![0xFF; 16]].concat(),
    );
    data[80 + 64 + 15] = 0x20;
    let dive = parse(&data, Model::I770R).unwrap();
    assert_eq!(dive.samples.len(), 5);
    assert_eq!(dive.samples.last().unwrap().time, Duration::from_secs(10));
    assert_eq!(dive.samples[3].pressures[0].tank, 1);
    assert!(matches!(
        dive.samples[3].deco,
        Some(divecomputer::dive::Deco::Stop { .. })
    ));
}

#[test]
fn profile_data_wraps_from_0x0064_0000_back_to_0x40000() {
    run(async {
        let mut device = Simulated::new(false);
        device.memory[0x44..0x48].copy_from_slice(&[0, 0x20, 0, 0x20]);
        let mut raw = record(3);
        raw.splice(112..112, vec![1; 272]);
        raw[4..6].copy_from_slice(&0x5FFFu16.to_le_bytes());
        raw[6..8].copy_from_slice(&0u16.to_le_bytes());
        raw[12..14].copy_from_slice(&23u16.to_le_bytes());
        device.memory[0x2000..0x2010].copy_from_slice(&raw[..16]);
        device.memory[0x0063_FF00..0x0064_0000].copy_from_slice(&raw[16..272]);
        device.memory[0x40000..0x40080].copy_from_slice(&raw[272..]);
        let mut session = Atom2::connect(SerialLink::new(device), NoDelay, None)
            .await
            .unwrap();
        let id = session.identify().await.unwrap();
        let mut result = vec![];
        session
            .download(
                &id,
                None,
                || false,
                |dive| {
                    result.push(dive);
                    ControlFlow::Continue(())
                },
            )
            .await
            .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].data(), raw);
        assert_eq!(
            parse(result[0].data(), Model::I770R).unwrap().samples.len(),
            19
        );
        let device = session.close().await.unwrap().into_inner();
        assert!(device.requests.contains(&vec![0xF6, 0x5F, 0xFF]));
        assert!(device.requests.contains(&vec![0xF6, 0, 0]));
    });
}

#[test]
fn skips_erased_entries_and_stops_before_overwritten_profiles() {
    run(async {
        for erased in [false, true] {
            let mut device = Simulated::new(false);
            if erased {
                device.memory[0x2000..0x2030].fill(0xFF);
            } else {
                device.memory[0x2014..0x2018].copy_from_slice(&[4, 0, 5, 0]);
            }
            let mut session = Atom2::connect(SerialLink::new(device), NoDelay, None)
                .await
                .unwrap();
            let id = session.identify().await.unwrap();
            let mut dives = vec![];
            session
                .download(
                    &id,
                    None,
                    || false,
                    |dive| {
                        dives.push(dive);
                        ControlFlow::Continue(())
                    },
                )
                .await
                .unwrap();
            assert_eq!(dives.len(), usize::from(!erased));
            assert!(session.close().await.unwrap().into_inner().closed);
        }
    });
}

#[test]
fn rejects_out_of_ring_profile_and_impossible_high_memory_length() {
    run(async {
        for (offset, value) in [(0x2024, 0x6000u16), (0x202C, 0x0FFF)] {
            let mut device = Simulated::new(false);
            device.memory[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
            let mut session = Atom2::connect(SerialLink::new(device), NoDelay, None)
                .await
                .unwrap();
            let id = session.identify().await.unwrap();
            assert!(
                session
                    .download(&id, None, || false, |_| ControlFlow::Continue(()))
                    .await
                    .is_err()
            );
            assert!(session.close().await.unwrap().into_inner().closed);
        }
    });
}

#[test]
fn every_short_ble_packet_and_oversized_payload_is_rejected() {
    struct Packets(VecDeque<Vec<u8>>);
    impl PacketLink for Packets {
        fn max_packet_len(&self) -> usize {
            20
        }
        async fn send(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
        async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
            self.0.pop_front().ok_or(Error::Timeout)
        }
        async fn purge(&mut self) -> Result<()> {
            Ok(())
        }
    }
    run(async {
        let cases = [
            vec![],
            vec![0xCD],
            vec![0xCD, 0xC0],
            vec![0xCD, 0xC0, 0],
            vec![0xCD, 0xC0, 0, 0],
            vec![0xCD, 0xC0, 0, 2, 0x5A],
            vec![0xCD, 0xC0, 0, 17, 0x5A],
        ];
        for packet in cases {
            let mut link = BleLink::new(Packets(VecDeque::from([packet])));
            assert!(link.exchange(&[0x84], 18).await.is_err());
        }
        let packets = (0..17)
            .map(|i| [vec![0xCD, 0xE0 | i, 0, 16], vec![0; 16]].concat())
            .collect();
        let mut link = BleLink::new(Packets(packets));
        assert!(link.exchange(&[0x84], 18).await.is_err());
    });
}

#[derive(Default)]
struct VtxPackets {
    replies: VecDeque<Vec<u8>>,
    requests: Vec<Vec<u8>>,
}
impl PacketLink for VtxPackets {
    fn max_packet_len(&self) -> usize {
        20
    }
    async fn send(&mut self, command: &[u8]) -> Result<()> {
        self.requests.push(command.to_vec());
        let response = match command {
            [0x84] => reply(b"OCEANVTX \0\0 2048", false),
            [0xb1, 0, 0] => {
                let mut config = [0; 16];
                config[8..10].copy_from_slice(&0x4557u16.to_be_bytes());
                config[10..13].copy_from_slice(&[0, 0x11, 0x24]);
                reply(&config, false)
            }
            [0xb1, 0, 4] => {
                let mut pointers = [0; 16];
                pointers[4..8].copy_from_slice(&[0, 9, 0, 9]);
                reply(&pointers, false)
            }
            [0xb1, 0, 0x90] => reply(&[0xff; 16], false),
            [0x6a, 5, 0xa5, 0] => vec![0xa5],
            other => panic!("unexpected VTX command {other:02x?}"),
        };
        self.replies.extend(response.chunks(7).map(<[u8]>::to_vec));
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.replies.pop_front().ok_or(Error::Timeout)
    }
    async fn purge(&mut self) -> Result<()> {
        self.replies.clear();
        Ok(())
    }
}
#[test]
fn vtx_raw_ble_uses_small_reads_without_wrapper_or_handshake() {
    use divecomputer::protocol::pelagic_atom2::VtxLink;
    run(async {
        let mut session = Atom2::connect(
            VtxLink::new(VtxPackets::default()),
            NoDelay,
            Some("EW001124"),
        )
        .await
        .unwrap();
        let identity = session.identify().await.unwrap();
        assert_eq!(identity.model().code(), 0x4557);
        assert_eq!(identity.serial(), "001124");
        session
            .download(
                &identity,
                None,
                || false,
                |_| panic!("erased logbook emitted dive"),
            )
            .await
            .unwrap();
        let packets = session.close().await.unwrap().into_inner();
        assert_eq!(
            packets.requests,
            [
                vec![0x84],
                vec![0xb1, 0, 0],
                vec![0xb1, 0, 4],
                vec![0xb1, 0, 0x90],
                vec![0x6a, 5, 0xa5, 0]
            ]
        );
        assert!(packets.replies.is_empty());
        assert!(
            Atom2::connect(
                VtxLink::new(VtxPackets::default()),
                NoDelay,
                Some("FQ001124")
            )
            .await
            .is_err()
        );
        assert!(
            Atom2::connect(VtxLink::new(VtxPackets::default()), NoDelay, None)
                .await
                .is_err()
        );
        assert!(
            Atom2::connect(
                BleLink::new(VtxPackets::default()),
                NoDelay,
                Some("EW001124")
            )
            .await
            .is_err()
        );
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SetupEvent {
    Configure(u32),
    Dtr(bool),
    Rts(bool),
    Sleep(Duration),
    Purge,
}
struct SetupPort {
    events: std::rc::Rc<std::cell::RefCell<Vec<SetupEvent>>>,
    fail_at: Option<usize>,
}
impl SetupPort {
    fn event(&self, event: SetupEvent) -> Result<()> {
        let mut events = self.events.borrow_mut();
        events.push(event);
        if self.fail_at == Some(events.len()) {
            Err(Error::Unsupported("simulated control failure"))
        } else {
            Ok(())
        }
    }
}
impl ByteStream for SetupPort {
    async fn read(&mut self, _: &mut [u8], _: Duration) -> Result<usize> {
        panic!("setup must not read commands")
    }
    async fn write(&mut self, _: &[u8]) -> Result<()> {
        panic!("setup must not send commands")
    }
    async fn purge(&mut self) -> Result<()> {
        self.event(SetupEvent::Purge)
    }
}
impl divecomputer::transport::SerialControl for SetupPort {
    async fn configure(&mut self, settings: divecomputer::transport::SerialSettings) -> Result<()> {
        use divecomputer::transport::{DataBits, FlowControl, Parity, StopBits};
        assert_eq!(settings.data_bits, DataBits::Eight);
        assert_eq!(settings.parity, Parity::None);
        assert_eq!(settings.stop_bits, StopBits::One);
        assert_eq!(settings.flow_control, FlowControl::None);
        self.event(SetupEvent::Configure(settings.baud_rate()))
    }
    async fn set_dtr(&mut self, value: bool) -> Result<()> {
        self.event(SetupEvent::Dtr(value))
    }
    async fn set_rts(&mut self, value: bool) -> Result<()> {
        self.event(SetupEvent::Rts(value))
    }
    async fn send_break(&mut self, _: Duration) -> Result<()> {
        panic!("Atom2 does not use BREAK")
    }
}
struct SetupClock(std::rc::Rc<std::cell::RefCell<Vec<SetupEvent>>>);
impl Clock for SetupClock {
    async fn sleep(&self, duration: Duration) {
        self.0.borrow_mut().push(SetupEvent::Sleep(duration));
    }
}
#[test]
fn serial_setup_applies_model_baud_and_reset_order_and_propagates_failures() {
    run(async {
        for (code, baud) in [
            (0x4557, 115_200),
            (0x455a, 115_200),
            (0x4552, 115_200),
            (0x4651, 115_200),
            (0x4648, 38_400),
        ] {
            let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let clock = SetupClock(events.clone());
            let port = SetupPort {
                events: events.clone(),
                fail_at: None,
            };
            let _ = SerialLink::open(port, &clock, Model::from_code(code).unwrap())
                .await
                .unwrap();
            assert_eq!(
                *events.borrow(),
                [
                    SetupEvent::Configure(baud),
                    SetupEvent::Dtr(true),
                    SetupEvent::Rts(false),
                    SetupEvent::Sleep(Duration::from_millis(100)),
                    SetupEvent::Rts(true),
                    SetupEvent::Sleep(Duration::from_millis(100)),
                    SetupEvent::Purge
                ]
            );
        }
        for fail_at in [1, 2, 3, 5, 7] {
            let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let clock = SetupClock(events.clone());
            let port = SetupPort {
                events: events.clone(),
                fail_at: Some(fail_at),
            };
            assert!(SerialLink::open(port, &clock, Model::I770R).await.is_err());
            assert_eq!(events.borrow().len(), fail_at);
        }
    });
}

#[test]
fn react_pro_white_dispatches_to_veo_format_through_atom2_context() {
    use divecomputer::protocol::registry::Parser;
    let model = Model::from_code(0x4354).unwrap();
    let mut record = vec![0; 64];
    record[1] = 12;
    record[2] = 30;
    record[3] = 14;
    record[5] = 0x90;
    record[7] = 0x60;
    record[42] = 30;
    record[46] = 68;
    record[47] = 0x10;
    record[54] = 32;
    let dive = Parser::PelagicAtom2((model, 2026)).parse(&record).unwrap();
    assert_eq!(dive.device.model.as_deref(), Some("Pelagic 4354"));
    assert_eq!(dive.start.unwrap().to_string(), "2009-06-12T14:30:00");
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(dive.samples[0].time, Duration::from_secs(15));
    assert!((dive.samples[0].depth.unwrap().metres() - 9.144).abs() < 1e-9);
    assert!((dive.samples[0].temperature.unwrap().celsius() - 20.0).abs() < 1e-9);
    assert!((dive.gas_mixes[0].oxygen.percent() - 32.0).abs() < f64::EPSILON);
    for size in 0..56 {
        assert!(parse(&record[..size], model).is_err());
    }
    record[7] = 0;
    assert!(parse_with_year(&record, model, 2026).is_err());
}

fn i450t_freedive_record(day: u8) -> Vec<u8> {
    let mut record = vec![0; 80];
    record[6] = 0x26;
    record[7] = 11;
    record[8] = day;
    record[12] = 0x34;
    record[13] = 0x12;
    record[64..66].copy_from_slice(&160u16.to_le_bytes());
    record[68..70].copy_from_slice(&320u16.to_le_bytes());
    record[76..80].fill(0xff);
    record
}
fn i450t_device() -> Simulated {
    let mut device = Simulated {
        memory: vec![0xff; 0x40000],
        version: Some(*b"AQUAI450 \0\0 2048"),
        ..Simulated::default()
    };
    device.memory[8..10].copy_from_slice(&0x4641u16.to_be_bytes());
    device.memory[10..13].copy_from_slice(&[0, 0x11, 0x24]);
    device.memory[0xe4..0xe6].copy_from_slice(&0x440u16.to_le_bytes());
    device.memory[0xe6..0xe8].copy_from_slice(&0x460u16.to_le_bytes());
    for (address, page, day) in [(0x440, 0x140u16, 0x28), (0x460, 0x145u16, 0x29)] {
        let mut record = i450t_freedive_record(day);
        record[16..18].copy_from_slice(&page.to_le_bytes());
        record[18..20].copy_from_slice(&(page + 2).to_le_bytes());
        device.memory[address..address + 32].copy_from_slice(&record[..32]);
        let start = usize::from(page) * 16;
        device.memory[start..start + 48].copy_from_slice(&record[32..]);
    }
    device
}
#[test]
fn i450t_alternate_logbook_replays_fingerprints_stop_and_cancellation() {
    use divecomputer::protocol::pelagic_atom2::{Logbook, parse_i450t_freedive};
    run(async {
        let mut session = Atom2::connect(SerialLink::new(i450t_device()), NoDelay, None)
            .await
            .unwrap();
        let identity = session.identify().await.unwrap();
        let mut records = Vec::new();
        session
            .download_logbook(
                &identity,
                Logbook::I450tFreedive,
                None,
                || false,
                |raw| {
                    records.push(raw);
                    ControlFlow::Continue(())
                },
            )
            .await
            .unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].fingerprint().len(), 32);
        assert_eq!(
            parse_i450t_freedive(records[0].data())
                .unwrap()
                .start
                .unwrap()
                .day(),
            29
        );
        assert_eq!(
            parse_i450t_freedive(records[1].data())
                .unwrap()
                .start
                .unwrap()
                .day(),
            28
        );
        let mut count = 0;
        session
            .download_logbook(
                &identity,
                Logbook::I450tFreedive,
                Some(records[0].fingerprint()),
                || false,
                |_| {
                    count += 1;
                    ControlFlow::Continue(())
                },
            )
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert!(
            session
                .download_logbook(
                    &identity,
                    Logbook::I450tFreedive,
                    Some(&[0; 16]),
                    || false,
                    |_| { ControlFlow::Continue(()) }
                )
                .await
                .is_err()
        );
        assert_eq!(
            session
                .download_logbook(
                    &identity,
                    Logbook::I450tFreedive,
                    None,
                    || true,
                    |_| ControlFlow::Continue(())
                )
                .await
                .unwrap(),
            DownloadOutcome::Cancelled
        );
        assert_eq!(
            session
                .download_logbook(
                    &identity,
                    Logbook::I450tFreedive,
                    None,
                    || false,
                    |_| ControlFlow::Break(())
                )
                .await
                .unwrap(),
            DownloadOutcome::Stopped
        );
        assert!(session.close().await.unwrap().into_inner().closed);
    });
}
#[test]
fn i450t_freedive_parser_preserves_zero_depth_and_rejects_bad_geometry_dates() {
    use divecomputer::protocol::pelagic_atom2::parse_i450t_freedive;
    let mut record = i450t_freedive_record(0x29);
    let dive = parse_i450t_freedive(&record).unwrap();
    assert_eq!(dive.start.unwrap().to_string(), "2026-11-29T12:34:00");
    assert_eq!(dive.mode, Some(divecomputer::dive::DiveMode::Freedive));
    assert_eq!(dive.samples.len(), 3);
    assert_eq!(dive.samples[2].time, Duration::from_secs(3));
    assert!(dive.samples[2].depth.unwrap().metres().abs() < f64::EPSILON);
    assert!((dive.max_depth.unwrap().metres() - 6.096).abs() < 1e-9);
    assert_eq!(dive.gas_mixes, []);
    for size in 0..64 {
        assert!(parse_i450t_freedive(&record[..size]).is_err());
    }
    assert!(parse_i450t_freedive(&record[..79]).is_err());
    record[6] = 0xfa;
    assert!(parse_i450t_freedive(&record).is_err());
    record[6] = 0x26;
    record[7] = 0;
    assert!(parse_i450t_freedive(&record).is_err());
}

#[test]
fn captured_i770r_surface_seconds_are_binary_and_keep_sample_alignment() {
    // Surface durations from a user backup, inserted into a synthetic record.
    for (minutes, seconds, steps) in [
        (0u8, 0x1bu8, 13usize),
        (1, 0x1c, 44),
        (0, 0x11, 8),
        (4, 0x2c, 142),
    ] {
        let mut data = record(3);
        let mut surface = [0; 16];
        surface[..3].copy_from_slice(&[0xbb, minutes, seconds]);
        data.splice(80..80, surface);
        let dive = parse(&data, Model::I770R).unwrap();
        assert_eq!(dive.samples.len(), steps + 2);
        assert_eq!(
            dive.samples[steps].time,
            Duration::from_secs((steps as u64 + 1) * 2)
        );
        assert!(dive.samples[..steps].iter().all(|sample| {
            sample
                .depth
                .is_some_and(|depth| depth.metres().abs() < 1e-9)
        }));
    }
}
