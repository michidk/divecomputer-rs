//! Synthetic specification-derived data, not device captures.
#![cfg(feature = "cressi-goa")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp,
    clippy::unused_async_trait_impl,
    clippy::chunks_exact_to_as_chunks,
    clippy::manual_is_multiple_of
)]
mod common;
use common::{NoDelay, Replay, run};
use divecomputer::protocol::cressi_goa::{
    BleSession, Identity, Record, Session, decode, encode, index, parse,
};
use divecomputer::{
    Error, Result,
    checksum::{CRC_16_IBM_3740, CRC_16_XMODEM},
    transport::PacketLink,
};
use std::{collections::VecDeque, time::Duration};
fn identity() -> Vec<u8> {
    vec![0x12, 0x34, 0x56, 0x78, 2, 200, 0, 0, 0]
}
fn log() -> Vec<u8> {
    let mut data = vec![0; 84];
    data[..2].copy_from_slice(&7u16.to_le_bytes());
    data[2] = 4;
    data[4..10].copy_from_slice(&[0xe8, 7, 3, 15, 10, 20]);
    data[10..12].copy_from_slice(&1u16.to_le_bytes());
    data[18] = 21;
    data[23..25].copy_from_slice(&1013u16.to_le_bytes());
    let crc = CRC_16_IBM_3740.checksum(&data[..80]);
    data[80..82].copy_from_slice(&crc.to_le_bytes());
    data[82..84].copy_from_slice(&(123u16 << 2).to_le_bytes());
    data
}
fn entry() -> Vec<u8> {
    let mut e = vec![0; 15];
    e[..2].copy_from_slice(&7u16.to_le_bytes());
    e[3..9].copy_from_slice(&[0xe8, 7, 3, 15, 10, 20]);
    e
}
fn bulk(payload: &[u8]) -> Vec<u8> {
    let mut b = u16::try_from(payload.len())
        .unwrap_or_default()
        .to_le_bytes()
        .to_vec();
    b.extend(payload);
    b.resize(b.len().div_ceil(512) * 512, 0);
    b
}
fn serial_bulk(exchanges: &mut Vec<(Vec<u8>, Vec<u8>)>, cmd: Vec<u8>, payload: &[u8]) {
    let mut response = vec![0xaa, 0xaa, 0xaa, 0, 0x21, 0x43, 0x34, 0x55];
    for (i, block) in bulk(payload).chunks_exact(512).enumerate() {
        let block_number = u8::try_from(i).unwrap_or_default();
        response.extend([1, block_number, !block_number]);
        response.extend(block);
        response.extend(CRC_16_XMODEM.checksum(block).to_le_bytes());
    }
    // Release one block at a time for ACK-driven replay.
    let first = response[..8 + 517].to_vec();
    exchanges.push((cmd, first));
    let remaining = &response[8 + 517..];
    for block in remaining.chunks_exact(517) {
        exchanges.push((vec![6], block.to_vec()));
    }
    exchanges.push((vec![6], vec![4]));
    exchanges.push((vec![6], vec![]));
}
#[test]
fn documented_serial_frames_and_crc_failures() {
    assert_eq!(
        encode(0, &[]).unwrap(),
        [0xaa, 0xaa, 0xaa, 0, 0, 0, 0, 0x55]
    );
    assert_eq!(
        encode(0x21, &[]).unwrap(),
        [0xaa, 0xaa, 0xaa, 0, 0x21, 0x43, 0x34, 0x55]
    );
    assert_eq!(
        encode(0x22, &[1, 0]).unwrap(),
        [0xaa, 0xaa, 0xaa, 2, 0x22, 1, 0, 0xff, 0x36, 0x55]
    );
    let mut frame = encode(0x22, &[1, 0]).unwrap();
    assert_eq!(decode(&frame).unwrap().1, [1, 0]);
    frame[6] ^= 1;
    assert!(decode(&frame).is_err());
    for n in 0..frame.len() {
        assert!(decode(&frame[..n]).is_err());
    }
}
#[test]
fn synthetic_serial_identify_index_dive_exit() {
    let mut exchanges = vec![(encode(0, &[]).unwrap(), encode(0, &identity()).unwrap())];
    serial_bulk(&mut exchanges, encode(0x23, &[]).unwrap(), &entry());
    serial_bulk(&mut exchanges, encode(0x22, &[7, 0]).unwrap(), &log());
    exchanges.push((encode(0x1d, &[]).unwrap(), encode(0x21, &[]).unwrap()));
    run(async {
        let mut s = Session::open(Replay::new(exchanges), NoDelay)
            .await
            .unwrap();
        let records = common::collected!(|sink| s.download(None, || false, sink).await).unwrap();
        assert_eq!(records.len(), 1);
        let dive = parse(&records[0]).unwrap();
        assert_eq!(dive.samples[0].depth.unwrap().metres(), 12.3);
        assert_eq!(dive.samples[0].time.as_secs(), 5);
        assert_eq!(dive.surface_pressure.unwrap().bar(), 1.013);
        s.close().await.unwrap().finished_8n1();
    });
}
#[test]
fn identity_mapping_and_index_alignment() {
    for (fw, format) in [
        (100u16, 3),
        (161, 0),
        (166, 1),
        (170, 2),
        (200, 4),
        (300, 5),
    ] {
        let mut raw = identity();
        raw[5..7].copy_from_slice(&fw.to_le_bytes());
        assert_eq!(Identity::parse(&raw).unwrap().format, format);
    }
    let id = Identity::parse(&identity()).unwrap();
    assert!(index(&id, &[0; 14]).is_err());
    let mut raw = identity();
    raw[5..7].copy_from_slice(&150u16.to_le_bytes());
    assert!(Identity::parse(&raw).is_err());
}
#[test]
fn rejects_log_corruption_truncation_and_bad_gas() {
    let id = Identity::parse(&identity()).unwrap();
    let e = index(&id, &entry()).unwrap().remove(0);
    let original = Record::new(&id, e.clone(), log()).unwrap();
    let make = |data: Vec<u8>| {
        let mut modified = original.clone();
        modified.dive = divecomputer::dive::RawDive::new(e.fingerprint.clone(), data);
        modified
    };
    let data = log();
    for n in 0..data.len() {
        assert!(parse(&make(data[..n].to_vec())).is_err());
    }
    let mut bad = data.clone();
    bad[5] ^= 1;
    assert!(parse(&make(bad)).is_err());
    let mut bad = data;
    bad[82..84].copy_from_slice(&((1u16 << 13) | 4).to_le_bytes());
    assert!(parse(&make(bad)).is_err());
}
struct BleReplay {
    exchanges: VecDeque<(Vec<u8>, Vec<Vec<u8>>)>,
    incoming: VecDeque<Vec<u8>>,
}
impl PacketLink for BleReplay {
    fn max_packet_len(&self) -> usize {
        20
    }
    async fn send(&mut self, p: &[u8]) -> Result<()> {
        assert!(self.incoming.is_empty());
        let (expected, packets) = self.exchanges.pop_front().ok_or(Error::Disconnected)?;
        assert_eq!(p, expected);
        self.incoming.extend(packets);
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.incoming.pop_front().ok_or(Error::Timeout)
    }
    async fn purge(&mut self) -> Result<()> {
        self.incoming.clear();
        Ok(())
    }
}
fn notifications(payload: &[u8]) -> Vec<Vec<u8>> {
    let mut b = bulk(payload);
    b.extend(b"EOT xmodem\0\0\0\0\0\0");
    b.chunks(19).map(<[u8]>::to_vec).collect()
}
#[test]
fn ble_fragmented_notifications_and_big_endian_dive_number() {
    run(async {
        let link = BleReplay {
            exchanges: vec![
                (vec![2, 0], notifications(&entry())),
                (vec![3, 0, 7], notifications(&log())),
            ]
            .into(),
            incoming: VecDeque::new(),
        };
        let mut s = BleSession::new(link, NoDelay, Identity::parse(&identity()).unwrap());
        let records = common::collected!(|sink| s.download(None, || false, sink).await).unwrap();
        assert_eq!(records.len(), 1);
        assert!(parse(&records[0]).is_ok());
        let link = s.into_inner();
        assert!(link.exchanges.is_empty());
        assert!(link.incoming.is_empty());
    });
}
#[test]
fn ble_length_prefix_boundary_crosses_second_block() {
    run(async {
        let mut entries = vec![0; 510];
        entries[495..510].copy_from_slice(&entry());
        let link = BleReplay {
            exchanges: vec![
                (vec![2, 0], notifications(&entries)),
                (vec![3, 0, 7], notifications(&log())),
            ]
            .into(),
            incoming: VecDeque::new(),
        };
        let mut s = BleSession::new(link, NoDelay, Identity::parse(&identity()).unwrap());
        assert_eq!(
            common::collected!(|sink| s.download(None, || false, sink).await)
                .unwrap()
                .len(),
            1
        );
    });
}

#[test]
fn serial_nak_then_retransmission_is_checked() {
    let payload = entry();
    let blocks = bulk(&payload);
    let block = &blocks[..512];
    let mut packet = vec![1, 1, 254];
    packet.extend(block);
    packet.extend(CRC_16_XMODEM.checksum(block).to_le_bytes());
    let mut bad = packet.clone();
    bad[515] ^= 1;
    let mut response = encode(0x21, &[]).unwrap();
    response.extend(bad);
    let exchanges = vec![
        (encode(0, &[]).unwrap(), encode(0, &identity()).unwrap()),
        (encode(0x23, &[]).unwrap(), response),
        (vec![0x15], packet),
        (vec![6], vec![4]),
        (vec![6], vec![]),
        (encode(0x1d, &[]).unwrap(), encode(0x21, &[]).unwrap()),
    ];
    run(async {
        let mut s = Session::open(Replay::new(exchanges), NoDelay)
            .await
            .unwrap();
        assert!(
            common::collected!(|sink| s
                .download(Some(&[0xe8, 7, 3, 15, 10, 20]), || false, sink)
                .await)
            .unwrap()
            .is_empty()
        );
        s.close().await.unwrap().finished_8n1();
    });
}

#[test]
fn every_documented_layout_parses_a_synthetic_record() {
    for version in 0..=5u16 {
        for mode in [0, 1, 2, 3, 5] {
            if mode == 5 && version != 4 {
                continue;
            }
            let header = match mode {
                0 | 1 => match version {
                    0 => 90,
                    1..=3 => 92,
                    4 => 82,
                    _ => 83,
                },
                2 => {
                    if version == 0 {
                        34
                    } else if version < 4 {
                        38
                    } else {
                        27
                    }
                }
                3 => {
                    if version == 0 {
                        38
                    } else if version < 4 {
                        40
                    } else {
                        28
                    }
                }
                _ => 28,
            };
            let mut id = identity();
            id.extend(version.to_le_bytes());
            let id = Identity::parse(&id).unwrap();
            let date_at = if version < 4 { 12 } else { 4 };
            let mut record = vec![0; header + if mode == 5 { 13 } else { 0 }];
            record[..2].copy_from_slice(&7u16.to_le_bytes());
            record[date_at..date_at + 6].copy_from_slice(&[0xe8, 7, 3, 15, 10, 20]);
            if version == 4 && mode <= 1 {
                record[2] = 2;
            }
            if version >= 4 && mode >= 2 {
                record[10] = 2;
            }
            let checksum = CRC_16_IBM_3740.checksum(&record[..header - 2]);
            record[header - 2..header].copy_from_slice(&checksum.to_le_bytes());
            let mut e = vec![0; if version < 4 { 23 } else { 15 }];
            e[..2].copy_from_slice(&7u16.to_le_bytes());
            e[2] = mode;
            let fp = if version < 4 { 17 } else { 3 };
            e[fp..fp + 6].copy_from_slice(&[0xe8, 7, 3, 15, 10, 20]);
            let entry = index(&id, &e).unwrap().remove(0);
            let record = Record::new(&id, entry, record).unwrap();
            assert!(parse(&record).is_ok(), "version {version} mode {mode}");
        }
    }
}

#[test]
fn temperature_depth_and_surface_words_use_elapsed_time() {
    let id = Identity::parse(&identity()).unwrap();
    let e = index(&id, &entry()).unwrap().remove(0);
    let mut data = log();
    data.truncate(82);
    data[2] = 1;
    let words = [(200u16 << 2) | 3, 123u16 << 2, (2u16 << 2) | 2, 234u16 << 2];
    data[10..12].copy_from_slice(&4u16.to_le_bytes());
    let crc = CRC_16_IBM_3740.checksum(&data[..80]);
    data[80..82].copy_from_slice(&crc.to_le_bytes());
    for word in words {
        data.extend(word.to_le_bytes());
    }
    let r = Record::new(&id, e, data).unwrap();
    let dive = parse(&r).unwrap();
    assert_eq!(dive.samples.len(), 3);
    assert_eq!(dive.samples[0].time.as_millis(), 500);
    assert_eq!(dive.samples[0].temperature.unwrap().celsius(), 20.0);
    assert_eq!(dive.samples[1].time.as_millis(), 2500);
    assert_eq!(dive.samples[1].depth.unwrap().metres(), 0.0);
    assert_eq!(dive.samples[2].time.as_millis(), 3000);
}

#[test]
fn ble_callback_delivery_survives_later_failure_and_can_stop_before_it() {
    run(async {
        for stop in [false, true] {
            let mut newest_entry = entry();
            newest_entry[..2].copy_from_slice(&8u16.to_le_bytes());
            let mut entries = entry();
            entries.extend(newest_entry);
            let mut newest_log = log();
            newest_log[..2].copy_from_slice(&8u16.to_le_bytes());
            let crc = CRC_16_IBM_3740.checksum(&newest_log[..80]);
            newest_log[80..82].copy_from_slice(&crc.to_le_bytes());
            let link = BleReplay {
                exchanges: vec![
                    (vec![2, 0], notifications(&entries)),
                    (vec![3, 0, 8], notifications(&newest_log)),
                ]
                .into(),
                incoming: VecDeque::new(),
            };
            let mut session = BleSession::new(link, NoDelay, Identity::parse(&identity()).unwrap());
            let mut delivered = Vec::new();
            let result = session
                .download(
                    None,
                    || false,
                    |record| {
                        delivered.push(record);
                        if stop {
                            core::ops::ControlFlow::Break(())
                        } else {
                            core::ops::ControlFlow::Continue(())
                        }
                    },
                )
                .await;
            assert_eq!(delivered.len(), 1);
            assert_eq!(delivered[0].entry.number, 8);
            assert_eq!(result.is_ok(), stop);
            assert!(parse(&delivered[0]).is_ok());
        }
    });
}
