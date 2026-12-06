//! Specification-derived synthetic Divesoft fragments and DLF records.
#![cfg(feature = "divesoft-freedom")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{
    Error, Result,
    checksum::{CRC_16_IBM_SDLC, CRC_16_MODBUS},
    transport::PacketLink,
};
use divecomputer_protocol::divesoft_freedom::{PointTail, Session, encode, parse};
use std::{
    collections::VecDeque,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return v;
        }
    }
}
fn record() -> Vec<u8> {
    let mut data = vec![0; 48];
    data[..4].copy_from_slice(b"DivE");
    data[12..16].copy_from_slice(&((1u32 << 27) | 0x1e).to_le_bytes());
    data[16..20].copy_from_slice(&(1u32 | (200 << 18)).to_le_bytes());
    data[20..22].copy_from_slice(&1234u16.to_le_bytes());
    let crc = CRC_16_MODBUS.checksum(&data[6..32]);
    data[4..6].copy_from_slice(&crc.to_le_bytes());
    data[32..36].copy_from_slice(&(10u32 << 4).to_le_bytes());
    data[36..38].copy_from_slice(&1234u16.to_le_bytes());
    data[40..44].copy_from_slice(&(200u32 << 20).to_le_bytes());
    data
}
fn reply(seq: u8, kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut fragment = vec![seq, 0x40];
    fragment.extend(kind.to_le_bytes());
    fragment.extend(u16::try_from(payload.len()).unwrap_or(0).to_le_bytes());
    fragment.extend(payload);
    fragment.extend(CRC_16_IBM_SDLC.checksum(&fragment).to_le_bytes());
    let mut wire = vec![0x7e];
    for byte in fragment {
        if matches!(byte, 0x7e | 0x7d) {
            wire.extend([0x7d, byte ^ 32]);
        } else {
            wire.push(byte);
        }
    }
    wire.push(0x7e);
    wire
}
struct Link {
    input: VecDeque<Vec<u8>>,
    writes: VecDeque<Vec<u8>>,
}
impl PacketLink for Link {
    fn max_packet_len(&self) -> usize {
        244
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
    async fn send(&mut self, p: &[u8]) -> Result<()> {
        assert_eq!(Some(p.to_vec()), self.writes.pop_front());
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.input.pop_front().ok_or(Error::Timeout)
    }
}
#[test]
fn published_frames_and_checked_dlf() -> Result<()> {
    assert_eq!(
        encode(1, 0, true, 2, b"\x01\x00dcrs")?,
        [
            0x7e, 1, 0xc0, 2, 0, 6, 0, 1, 0, b'd', b'c', b'r', b's', 8, 0x78, 0x7e
        ]
    );
    assert_eq!(
        encode(2, 0, true, 4, &[])?,
        [0x7e, 2, 0xc0, 4, 0, 0, 0, 0x42, 0xc6, 0x7e]
    );
    let raw = record();
    let dive = parse(&raw, PointTail::Preserve)?;
    assert_eq!(dive.samples.len(), 1);
    assert!((dive.samples[0].depth.ok_or(Error::Disconnected)?.metres() - 12.34).abs() < 1e-9);
    assert_eq!(dive.utc_offset, None);
    let mut broken = raw;
    broken[9] ^= 1;
    assert!(parse(&broken, PointTail::Preserve).is_err());
    Ok(())
}
#[test]
fn list_download_replay_and_header_mismatch() -> Result<()> {
    run(async {
        for (mismatch, accepted) in [(false, 0u16), (false, 1), (true, 0), (true, 1)] {
            let raw = record();
            let mut connected = vec![0; 36];
            connected[..2].copy_from_slice(&accepted.to_le_bytes());
            connected[2] = 1;
            let mut listing = 7u32.to_le_bytes().to_vec();
            listing.extend([42; 20]);
            listing.extend(&raw[..32]);
            let mut downloaded = raw.clone();
            if mismatch {
                downloaded[8] ^= 1;
            }
            let packets = [
                reply(1, 3, &connected),
                reply(2, 67, &listing),
                reply(3, 65, &downloaded),
            ];
            let input = packets
                .iter()
                .flat_map(|p| p.chunks(7).map(<[u8]>::to_vec))
                .collect();
            let mut request = 7u32.to_le_bytes().to_vec();
            request.extend(0u32.to_le_bytes());
            request.extend(48u32.to_le_bytes());
            let writes = VecDeque::from([
                encode(1, 0, true, 2, b"\x01\x00dcrs")?,
                encode(2, 0, true, 66, &[255, 255, 255, 255, 1, 100])?,
                encode(3, 0, true, 64, &request)?,
            ]);
            let mut session = Session::connect(Link { input, writes }, "dcrs", 4096).await?;
            let mut records = vec![];
            let result = session
                .download(None, 10, |r| {
                    records.push(r);
                    ControlFlow::Continue(())
                })
                .await;
            if mismatch {
                assert!(result.is_err());
                assert!(
                    session
                        .download(None, 10, |_| ControlFlow::Continue(()))
                        .await
                        .is_err()
                );
            } else {
                result?;
                assert_eq!(records[0].data(), raw);
            }
            assert!(session.close().writes.is_empty());
        }
        Ok(())
    })
}

#[test]
fn delimiter_only_notifications_exhaust_a_framing_budget() -> Result<()> {
    run(async {
        let mut connected = vec![0; 36];
        connected[2] = 1;
        let mut input = VecDeque::from(vec![vec![0x7e]; 600]);
        input.push_back(reply(1, 3, &connected));
        let result = Session::connect(
            Link {
                input,
                writes: VecDeque::from([encode(1, 0, true, 2, b"\x01\x00dcrs")?]),
            },
            "dcrs",
            4096,
        )
        .await;
        match result {
            Err(Error::Protocol(message)) => assert!(message.contains("budget")),
            _ => panic!("delimiter flood must fail before the subsequent valid reply"),
        }
        Ok(())
    })
}

#[test]
fn mounted_dlf_downloads_sort_filter_cancel_and_reject_changes() -> Result<()> {
    use divecomputer_core::transport::storage::{DirectoryEntry, EntryKind, FileStore};
    use divecomputer_protocol::divesoft_freedom::download_files;
    struct Files {
        reads: usize,
        changed: bool,
    }
    impl FileStore for Files {
        async fn list(&mut self, path: &str) -> Result<Vec<DirectoryEntry>> {
            Ok(match path {
                "" => vec![DirectoryEntry::new("divelog".into(), EntryKind::Directory)],
                "divelog" => vec![
                    DirectoryEntry::new("00000001.dlf".into(), EntryKind::File),
                    DirectoryEntry::new("00000002.DLF".into(), EntryKind::File),
                    DirectoryEntry::new("note.txt".into(), EntryKind::File),
                ],
                _ => return Err(Error::Disconnected),
            })
        }
        async fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>> {
            self.reads += 1;
            let mut raw = record();
            let time: u32 = if path.ends_with("00000001.dlf") {
                100
            } else {
                200
            };
            raw[8..12].copy_from_slice(&time.to_le_bytes());
            let crc = CRC_16_MODBUS.checksum(&raw[6..32]);
            raw[4..6].copy_from_slice(&crc.to_le_bytes());
            if self.changed && self.reads > 2 {
                raw[36] ^= 1;
            }
            if raw.len() > limit {
                return Err(Error::Disconnected);
            }
            Ok(raw)
        }
    }
    run(async {
        let mut files = Files {
            reads: 0,
            changed: false,
        };
        let mut times = Vec::new();
        download_files(&mut files, None, 1024, 2, PointTail::Preserve, |raw| {
            times.push(raw.fingerprint().to_vec());
            ControlFlow::Continue(())
        })
        .await?;
        assert_eq!(times, [200u32.to_le_bytes(), 100u32.to_le_bytes()]);
        files.reads = 0;
        times.clear();
        download_files(&mut files, Some(100), 1024, 2, PointTail::Preserve, |raw| {
            times.push(raw.fingerprint().to_vec());
            ControlFlow::Continue(())
        })
        .await?;
        assert_eq!(times, [200u32.to_le_bytes()]);
        files.reads = 0;
        download_files(&mut files, None, 1024, 2, PointTail::Preserve, |_| {
            ControlFlow::Break(())
        })
        .await?;
        assert_eq!(files.reads, 3);
        files.reads = 0;
        files.changed = true;
        assert!(
            download_files(&mut files, None, 1024, 2, PointTail::Preserve, |_| {
                ControlFlow::Continue(())
            })
            .await
            .is_err()
        );
        files.reads = 0;
        assert!(
            download_files(&mut files, None, 1024, 1, PointTail::Preserve, |_| {
                ControlFlow::Continue(())
            })
            .await
            .is_err()
        );
        Ok(())
    })
}

fn dlf_records(records: &[[u8; 16]], rebreather: bool) -> Vec<u8> {
    let mut raw = record()[..32].to_vec();
    let count = u32::try_from(records.len()).unwrap_or(0);
    raw[12..16]
        .copy_from_slice(&((if rebreather { 2u32 } else { 1u32 } << 27) | 0x1e).to_le_bytes());
    raw[16..20].copy_from_slice(&(count | (200 << 18)).to_le_bytes());
    raw[26..28].copy_from_slice(&[21, 0]);
    let crc = CRC_16_MODBUS.checksum(&raw[6..32]);
    raw[4..6].copy_from_slice(&crc.to_le_bytes());
    for item in records {
        raw.extend(item);
    }
    raw
}
fn dlf_record(class: u32, id: u32, seconds: u32, payload: &[u8]) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&(class | (seconds << 4) | (id << 21)).to_le_bytes());
    bytes[4..4 + payload.len()].copy_from_slice(payload);
    bytes
}
fn tank_configuration(slot: u8, gas_id: u8, oxygen: u8) -> [u8; 16] {
    dlf_record(6, 7, 0, &[oxygen, 0, 120, 0, 200, 0, slot, gas_id])
}
#[test]
fn tank_slots_pressures_and_prerelease_gas_ids_are_mapped() -> Result<()> {
    use divecomputer_core::dive::GasUsage;
    let records = [
        tank_configuration(5, 0, 21),
        tank_configuration(1, 0, 100), // Broken firmware oxygen ID becomes 10.
        tank_configuration(11, 1, 18), // Broken firmware diluent ID becomes 11.
        dlf_record(6, 9, 0, &[32, 0, 1]),
        dlf_record(7, 7, 1, &[0, 90, 0, 0, 0, 100, 0, 0, 0, 0, 0, 80]),
        dlf_record(7, 7, 2, &[255, 85, 0, 0, 0, 95, 0, 0, 0, 0, 0, 0]),
    ];
    let dive = parse(&dlf_records(&records, true), PointTail::Preserve)?;
    assert_eq!(dive.tanks.len(), 3);
    assert_eq!(
        dive.tanks[0]
            .volume
            .map(divecomputer_core::units::Volume::litres),
        Some(12.0)
    );
    assert_eq!(
        dive.tanks[0]
            .working_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(200.0)
    );
    assert_eq!(
        dive.gas_mixes
            .iter()
            .map(|g| g.oxygen.percent())
            .collect::<Vec<_>>(),
        [21.0, 100.0, 18.0, 32.0, 21.0]
    );
    assert_eq!(dive.gas_mixes[1].usage, Some(GasUsage::Oxygen));
    assert_eq!(dive.gas_mixes[2].usage, Some(GasUsage::Diluent));
    assert_eq!(dive.tanks[0].gas_mix, Some(0));
    assert_eq!(dive.tanks[1].gas_mix, Some(1));
    assert_eq!(
        dive.samples[0]
            .pressures
            .iter()
            .map(|p| (p.tank, p.pressure.bar()))
            .collect::<Vec<_>>(),
        [(1, 180.0), (0, 200.0), (2, 160.0)]
    );
    assert_eq!(
        dive.tanks[0]
            .begin_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(200.0)
    );
    assert_eq!(
        dive.tanks[0]
            .end_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(190.0)
    );
    assert_eq!(
        dive.tanks[2]
            .end_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(160.0)
    );
    assert_eq!(dive.samples[1].pressures.len(), 2);
    Ok(())
}
#[test]
fn tank_configuration_is_bounded_and_unknown_readings_are_not_assigned() -> Result<()> {
    assert!(
        parse(
            &dlf_records(&[tank_configuration(12, 0, 21)], false),
            PointTail::Preserve
        )
        .is_err()
    );
    let conflicting = [tank_configuration(0, 0, 21), tank_configuration(0, 1, 32)];
    assert!(parse(&dlf_records(&conflicting, false), PointTail::Preserve).is_err());
    let readings = [dlf_record(7, 7, 0, &[100, 255, 0])];
    let dive = parse(&dlf_records(&readings, false), PointTail::Preserve)?;
    assert_eq!(dive.tanks.len(), 0);
    assert_eq!(dive.samples.len(), 0);
    Ok(())
}
#[test]
fn tank_prepass_obeys_the_same_backward_time_policy() -> Result<()> {
    let records = [
        dlf_record(0, 0, 10, &[0; 12]),
        dlf_record(6, 7, 9, &[21, 0, 120, 0, 200, 0, 0, 0]),
        dlf_record(7, 7, 10, &[100]),
    ];
    let dive = parse(&dlf_records(&records, false), PointTail::Preserve)?;
    assert_eq!(dive.tanks.len(), 0);
    assert_eq!(dive.samples.len(), 1);
    Ok(())
}

#[test]
fn tank_geometry_sentinels_remain_absent() -> Result<()> {
    for (volume, pressure) in [(0u16, 0u16), (991, 401), (65535, 65535)] {
        let mut config = tank_configuration(0, 0, 21);
        config[6..8].copy_from_slice(&volume.to_le_bytes());
        config[8..10].copy_from_slice(&pressure.to_le_bytes());
        let dive = parse(&dlf_records(&[config], false), PointTail::Preserve)?;
        assert_eq!(dive.tanks[0].volume, None);
        assert_eq!(dive.tanks[0].working_pressure, None);
    }
    Ok(())
}

#[test]
fn unknown_connected_negotiation_values_are_rejected() -> Result<()> {
    run(async {
        for accepted in [2u16, u16::MAX] {
            let mut connected = vec![0; 36];
            connected[..2].copy_from_slice(&accepted.to_le_bytes());
            let result = Session::connect(
                Link {
                    input: VecDeque::from([reply(1, 3, &connected)]),
                    writes: VecDeque::from([encode(1, 0, true, 2, b"\x01\x00dcrs")?]),
                },
                "dcrs",
                4096,
            )
            .await;
            assert!(result.is_err());
        }
        Ok(())
    })
}

#[test]
fn primary_point_ceilings_require_explicit_interpretation() -> Result<()> {
    use divecomputer_core::{
        dive::{Deco, EventKind},
        units::Depth,
    };
    let mut positive = dlf_record(0, 0, 1, &[0; 12]);
    positive[8..12].copy_from_slice(&(7u32 | (12 << 10)).to_le_bytes());
    positive[12..14].copy_from_slice(&615u16.to_le_bytes());
    positive[14] = 0x7f;
    positive[15] = 130;
    let mut cleared = positive;
    cleared[..4].copy_from_slice(&((2u32 << 4) | (1023 << 21)).to_le_bytes());
    cleared[12..14].copy_from_slice(&0u16.to_le_bytes());
    let mut secondary = positive;
    secondary[..4].copy_from_slice(&((3u32 << 4) | (1 << 21)).to_le_bytes());
    let raw = dlf_records(&[positive, cleared, secondary], false);
    let interpreted = parse(&raw, PointTail::CeilingSetpoint)?;
    assert_eq!(interpreted.samples.len(), 3);
    assert_eq!(
        interpreted.samples[0].ceiling.map(Depth::metres),
        Some(6.15)
    );
    assert_eq!(interpreted.samples[0].deco, None);
    assert_eq!(
        interpreted.samples[0].time_to_surface,
        Some(Duration::from_secs(720))
    );
    assert_eq!(
        interpreted.samples[0]
            .setpoint
            .map(divecomputer_core::units::Pressure::bar),
        Some(1.3)
    );
    assert_eq!(interpreted.samples[1].ceiling.map(Depth::metres), Some(0.0));
    assert_eq!(
        interpreted.samples[1].deco,
        Some(Deco::Ndl {
            time: Duration::from_secs(420)
        })
    );
    assert_eq!(interpreted.samples[2].ceiling, None);
    assert_eq!(interpreted.samples[2].deco, None);

    let preserved = parse(&raw, PointTail::Preserve)?;
    assert!(
        preserved
            .samples
            .iter()
            .all(|sample| sample.ceiling.is_none() && sample.setpoint.is_none())
    );
    assert_eq!(
        preserved.samples[0].deco,
        Some(Deco::Ndl {
            time: Duration::from_secs(420)
        })
    );
    assert_eq!(preserved.events.len(), 2);
    assert_eq!(
        preserved.events[0].kind,
        EventKind::Vendor {
            code: 0x10000,
            value: u32::from_le_bytes([0x67, 0x02, 0x7f, 130])
        }
    );
    Ok(())
}
