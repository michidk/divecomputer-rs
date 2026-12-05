//! Synthetic FIT/GFDI protocol fixtures. No Garmin hardware capture is claimed.
#![cfg(feature = "garmin-descent")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{Error, Result, checksum::CRC_16_ARC, transport::PacketLink};
use divecomputer_protocol::garmin_descent::{Session, decode_message, encode_message, parse};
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
        if let Poll::Ready(value) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return value;
        }
    }
}
fn fit() -> Vec<u8> {
    let mut records = vec![0x40, 0, 0, 12, 0, 1, 0, 1, 0, 0, 53]; // sport definition and data.
    records.extend([0x41, 0, 0, 20, 0, 3, 253, 4, 0x86, 92, 4, 0x86, 13, 1, 1]);
    records.push(1);
    records.extend(0x40bd_a520u32.to_le_bytes());
    records.extend(12345u32.to_le_bytes());
    records.push(18);
    records.push(0xa1);
    records.extend(23456u32.to_le_bytes());
    records.push(0x7f); // compressed time 1, invalid temp carries 18.
    let mut bytes = vec![14, 0x20, 0x54, 8];
    bytes.extend(u32::try_from(records.len()).unwrap_or(0).to_le_bytes());
    bytes.extend(b".FIT");
    bytes.extend(CRC_16_ARC.checksum(&bytes).to_le_bytes());
    bytes.extend(records);
    bytes.extend(CRC_16_ARC.checksum(&bytes).to_le_bytes());
    bytes
}
struct Link {
    input: VecDeque<Vec<u8>>,
    writes: Vec<Vec<u8>>,
}
impl PacketLink for Link {
    fn max_packet_len(&self) -> usize {
        1024
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
    async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.writes.push(bytes.to_vec());
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.input.pop_front().ok_or(Error::Timeout)
    }
}
fn chunks(index: u16, data: &[u8], bad: bool) -> Result<Vec<Vec<u8>>> {
    let mut response = 5002u16.to_le_bytes().to_vec();
    response.extend([0, 0]);
    response.extend(u32::try_from(data.len()).unwrap_or(0).to_le_bytes());
    let mut chunk = vec![1];
    let crc = CRC_16_ARC.checksum(data);
    chunk.extend((if bad { crc ^ 1 } else { crc }).to_le_bytes());
    chunk.extend(0u32.to_le_bytes());
    chunk.extend(data);
    let _ = index;
    Ok(vec![
        encode_message(5000, &response)?,
        encode_message(5004, &chunk)?,
    ])
}
#[test]
fn published_cobs_frame_fit_fields_and_compressed_time() -> Result<()> {
    assert_eq!(
        encode_message(5031, &[])?,
        [0, 2, 6, 5, 0xa7, 0x13, 0x3b, 0x75, 0]
    );
    assert_eq!(
        decode_message(&[2, 6, 5, 0xa7, 0x13, 0x3b, 0x75], 64)?,
        (5031, vec![])
    );
    let bytes = fit();
    let dive = parse(&bytes)?;
    assert_eq!(dive.samples.len(), 2);
    assert_eq!(dive.samples[1].time, Duration::from_secs(1));
    assert_eq!(dive.samples[1].temperature, dive.samples[0].temperature);
    assert!((dive.samples[0].depth.ok_or(Error::Disconnected)?.metres() - 12.345).abs() < 1e-9);
    assert_eq!(dive.utc_offset, Some(0));
    for length in 0..bytes.len() {
        assert!(parse(&bytes[..length]).is_err());
    }
    let mut corrupt = bytes;
    corrupt[20] ^= 1;
    assert!(parse(&corrupt).is_err());
    Ok(())
}
#[test]
fn gfdi_directory_includes_last_entry_and_checks_running_crc() -> Result<()> {
    run(async {
        for bad in [false, true] {
            let mut identity = vec![0; 12];
            identity.extend([0, 0, 0]);
            let mut messages = vec![
                encode_message(5024, &identity)?,
                encode_message(5050, &[0])?,
            ];
            let bytes = fit();
            let mut directory = vec![0; 16];
            directory[..2].copy_from_slice(&7u16.to_le_bytes());
            directory[2] = 128;
            directory[3] = 4;
            directory[8..12]
                .copy_from_slice(&u32::try_from(bytes.len()).unwrap_or(0).to_le_bytes());
            directory[12..16].copy_from_slice(&0x40bd_a520u32.to_le_bytes());
            messages.extend(chunks(0, &directory, false)?);
            messages.push(encode_message(5036, &[])?);
            messages.extend(chunks(7, &bytes, bad)?);
            let input = messages
                .iter()
                .flat_map(|message| message.chunks(11).map(<[u8]>::to_vec))
                .collect();
            let mut session = Session::connect(
                Link {
                    input,
                    writes: vec![],
                },
                2048,
                4096,
                10,
            )
            .await?;
            let mut records = vec![];
            let result = session
                .download(None, 10, |r| {
                    records.push(r);
                    ControlFlow::Continue(())
                })
                .await;
            if bad {
                assert!(result.is_err());
                assert_eq!(records.len(), 0);
                assert!(
                    session
                        .download(None, 10, |_| ControlFlow::Continue(()))
                        .await
                        .is_err()
                );
            } else {
                result?;
                assert_eq!(records.len(), 1);
                assert_eq!(records[0].data(), bytes);
            }
            let link = session.close();
            assert!(link.input.is_empty());
        }
        Ok(())
    })
}

#[test]
fn gas_switch_requires_an_explicit_valid_gas_index() -> Result<()> {
    // A known gas 0 must not be selected when an event omits its data field.
    for gas_index in [None, Some(u32::MAX), Some(0)] {
        let event_fields = if gas_index.is_some() {
            vec![(0u8, 1u8, 0u8), (3, 4, 0x86)]
        } else {
            vec![(0, 1, 0)]
        };
        let mut records = vec![0x40, 0, 0, 12, 0, 1, 0, 1, 0, 0, 53];
        records.extend([0x41, 0, 0, 3, 1, 4, 254, 2, 0x84, 0, 1, 2, 1, 1, 2, 2, 1, 0]);
        records.extend([1, 0, 0, 0, 21, 1]);
        records.extend([0x42, 0, 0, 20, 0, 2, 253, 4, 0x86, 92, 4, 0x86, 2]);
        records.extend(0x40bd_a520u32.to_le_bytes());
        records.extend(1000u32.to_le_bytes());
        records.extend([
            0x43,
            0,
            0,
            21,
            0,
            u8::try_from(event_fields.len() + 1).unwrap_or(0),
        ]);
        records.extend([253, 4, 0x86]);
        for (number, size, base) in &event_fields {
            records.extend([*number, *size, *base]);
        }
        records.push(3);
        records.extend(0x40bd_a520u32.to_le_bytes());
        records.push(57);
        if let Some(value) = gas_index {
            records.extend(value.to_le_bytes());
        }
        let mut bytes = vec![12, 0x20, 0x54, 8];
        bytes.extend(u32::try_from(records.len()).unwrap_or(0).to_le_bytes());
        bytes.extend(b".FIT");
        bytes.extend(records);
        bytes.extend(CRC_16_ARC.checksum(&bytes).to_le_bytes());
        if gas_index == Some(0) {
            let parsed = parse(&bytes)?;
            assert_eq!(parsed.events.len(), 1);
            assert!(matches!(
                parsed.events[0].kind,
                divecomputer_core::dive::EventKind::GasSwitch { gas_mix: 0 }
            ));
        } else {
            assert!(parse(&bytes).is_err());
        }
    }
    Ok(())
}

fn fit_with_gas(helium: Option<u8>, mode: Option<u8>) -> Vec<u8> {
    let mut records = vec![0x40, 0, 0, 12, 0, 1, 0, 1, 0, 0, 53];
    let mut fields = vec![(254, 2, 0x84), (1, 1, 2), (2, 1, 0)];
    if helium.is_some() {
        fields.push((0, 1, 2));
    }
    if mode.is_some() {
        fields.push((3, 1, 0));
    }
    records.extend([0x41, 0, 0, 3, 1, u8::try_from(fields.len()).unwrap_or(0)]);
    for (id, size, kind) in fields {
        records.extend([id, size, kind]);
    }
    records.extend([1, 0, 0, 21, 1]);
    if let Some(value) = helium {
        records.push(value);
    }
    if let Some(value) = mode {
        records.push(value);
    }
    records.extend([0x42, 0, 0, 20, 0, 2, 253, 4, 0x86, 92, 4, 0x86, 2]);
    records.extend(0x40bd_a520u32.to_le_bytes());
    records.extend(1000u32.to_le_bytes());
    let mut bytes = vec![12, 0x20, 0x54, 8];
    bytes.extend(u32::try_from(records.len()).unwrap_or(0).to_le_bytes());
    bytes.extend(b".FIT");
    bytes.extend(records);
    bytes.extend(CRC_16_ARC.checksum(&bytes).to_le_bytes());
    bytes
}
#[test]
fn gas_composition_cannot_invent_missing_helium() -> Result<()> {
    assert!(parse(&fit_with_gas(None, Some(0))).is_err());
    assert!(parse(&fit_with_gas(Some(255), Some(0))).is_err());
    assert_eq!(
        parse(&fit_with_gas(Some(0), Some(0)))?.gas_mixes[0].usage,
        Some(divecomputer_core::dive::GasUsage::OpenCircuit)
    );
    for mode in [None, Some(255), Some(7)] {
        assert_eq!(
            parse(&fit_with_gas(Some(0), mode))?.gas_mixes[0].usage,
            None
        );
    }
    Ok(())
}

type FitFields = Vec<(u8, u8, Vec<u8>)>;
type FitMessage = (u16, FitFields);
fn fit_messages(messages: &[FitMessage]) -> Vec<u8> {
    let mut records = Vec::new();
    for (kind, fields) in messages {
        records.extend([0x40, 0, 0]);
        records.extend(kind.to_le_bytes());
        records.push(u8::try_from(fields.len()).unwrap_or(0));
        for (number, base, data) in fields {
            records.extend([*number, u8::try_from(data.len()).unwrap_or(0), *base]);
        }
        records.push(0);
        for (_, _, data) in fields {
            records.extend(data);
        }
    }
    let mut bytes = vec![14, 0x20, 0x54, 8];
    bytes.extend(u32::try_from(records.len()).unwrap_or(0).to_le_bytes());
    bytes.extend(b".FIT");
    bytes.extend(CRC_16_ARC.checksum(&bytes).to_le_bytes());
    bytes.extend(records);
    bytes.extend(CRC_16_ARC.checksum(&bytes).to_le_bytes());
    bytes
}
fn fit_u32(number: u8, value: u32) -> (u8, u8, Vec<u8>) {
    (number, 0x86, value.to_le_bytes().to_vec())
}
fn fit_u16(number: u8, value: u16) -> (u8, u8, Vec<u8>) {
    (number, 0x84, value.to_le_bytes().to_vec())
}
fn pod(id: u32, name: &str) -> FitMessage {
    (
        147,
        vec![
            (0, 0x8c, id.to_le_bytes().to_vec()),
            (52, 0, vec![28]),
            (2, 7, name.as_bytes().to_vec()),
        ],
    )
}
#[test]
fn fit_transmitter_ids_select_tanks_and_summary_pressures_win() -> Result<()> {
    let start = 0x40bd_a520;
    let bytes = fit_messages(&[
        (12, vec![(0, 0, vec![53])]),
        (
            323,
            vec![fit_u32(0, 22), fit_u16(1, 20000), fit_u16(2, 5000)],
        ),
        pod(11, "Back\0"),
        pod(22, "Stage\0"),
        (20, vec![fit_u32(253, start), fit_u32(92, 12345)]),
        (
            319,
            vec![fit_u32(253, start + 1), fit_u32(0, 22), fit_u16(1, 19000)],
        ),
        (
            319,
            vec![fit_u32(253, start + 2), fit_u32(0, 11), fit_u16(1, 18000)],
        ),
        (
            319,
            vec![fit_u32(253, start + 3), fit_u32(0, 11), fit_u16(1, 17000)],
        ),
        (
            319,
            vec![fit_u32(253, start + 4), fit_u32(0, 22), fit_u16(1, 65535)],
        ),
    ]);
    let dive = parse(&bytes)?;
    assert_eq!(dive.tanks.len(), 2);
    assert_eq!(dive.tanks[0].name.as_deref(), Some("Back"));
    assert_eq!(dive.tanks[1].name.as_deref(), Some("Stage"));
    assert_eq!(dive.samples[1].pressures[0].tank, 1);
    assert_eq!(dive.samples[2].pressures[0].tank, 0);
    assert_eq!(dive.samples[2].pressures[0].pressure.bar(), 180.0);
    assert_eq!(
        dive.tanks[0]
            .begin_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(180.0)
    );
    assert_eq!(
        dive.tanks[0]
            .end_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(170.0)
    );
    assert_eq!(
        dive.tanks[1]
            .begin_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(200.0)
    );
    assert_eq!(
        dive.tanks[1]
            .end_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(50.0)
    );
    assert_eq!(dive.samples.len(), 4);
    Ok(())
}
#[test]
fn fit_local_clock_uses_preferred_correlation_without_changing_elapsed_time() -> Result<()> {
    let start = 0x40bd_a520;
    let bytes = fit_messages(&[
        (12, vec![(0, 0, vec![53])]),
        (20, vec![fit_u32(253, start)]),
        (
            162,
            vec![fit_u32(253, start + 10), fit_u32(3, start + 10 + 3600)],
        ),
        (
            34,
            vec![fit_u32(253, start + 20), fit_u32(5, start + 20 - 12600)],
        ),
        (20, vec![fit_u32(253, start + 21)]),
    ]);
    let dive = parse(&bytes)?;
    assert_eq!(dive.utc_offset, Some(-12600));
    assert_eq!(dive.samples[1].time, Duration::from_secs(21));
    let utc = jiff::Timestamp::from_second(i64::from(start) + 631_065_600)
        .map_err(|_| Error::Disconnected)?;
    let expected = jiff::tz::Offset::from_seconds(-12600)
        .map_err(|_| Error::Disconnected)?
        .to_datetime(utc);
    assert_eq!(dive.start, Some(expected));
    Ok(())
}
#[test]
fn fit_ccr_alerts_change_setpoint_and_bailout_clears_sticky_value() -> Result<()> {
    let start = 0x40bd_a520;
    let alert = |seconds: u32, code: u32| {
        (
            21,
            vec![
                fit_u32(253, start + seconds),
                (0, 0, vec![56]),
                fit_u32(3, code),
            ],
        )
    };
    let record = |seconds: u32| (20, vec![fit_u32(253, start + seconds)]);
    let bytes = fit_messages(&[
        (12, vec![(0, 0, vec![53]), (1, 0, vec![63])]),
        (258, vec![(23, 2, vec![70]), (26, 2, vec![130])]),
        record(0),
        alert(1, 25),
        record(2),
        alert(3, 29),
        record(4),
        alert(5, 30),
        record(6),
    ]);
    let dive = parse(&bytes)?;
    assert_eq!(
        dive.samples
            .iter()
            .map(|s| s.setpoint.map(divecomputer_core::units::Pressure::bar))
            .collect::<Vec<_>>(),
        [Some(0.7), Some(1.3), Some(1.3), None, Some(1.3), Some(1.3)]
    );
    assert_eq!(dive.events.len(), 3);
    Ok(())
}
#[test]
fn fit_rejects_bad_correlations_names_and_missing_pressure_identity() -> Result<()> {
    let start = 0x40bd_a520;
    for message in [
        (34, vec![fit_u32(253, start), fit_u32(5, start + 200_000)]),
        (319, vec![fit_u32(253, start), fit_u16(1, 20000)]),
        (
            147,
            vec![fit_u32(0, 1), (52, 0, vec![28]), (2, 7, vec![255])],
        ),
    ] {
        let bytes = fit_messages(&[
            (12, vec![(0, 0, vec![53])]),
            (20, vec![fit_u32(253, start)]),
            message,
        ]);
        assert!(parse(&bytes).is_err());
    }
    let bytes = fit_messages(&[
        (12, vec![(0, 0, vec![53])]),
        (20, vec![fit_u32(253, start)]),
        (
            319,
            vec![fit_u32(253, start), fit_u32(0, 77), fit_u16(1, 20000)],
        ),
    ]);
    let dive = parse(&bytes)?;
    assert_eq!(dive.tanks.len(), 1);
    assert_eq!(dive.samples[1].pressures[0].tank, 0);
    assert_eq!(dive.samples[1].pressures[0].pressure.bar(), 200.0);
    Ok(())
}

#[test]
fn fit_heart_rate_preserves_bpm_and_clears_zero_or_invalid_readings() -> Result<()> {
    let start = 0x40bd_a520;
    let bytes = fit_messages(&[
        (12, vec![(0, 0, vec![53])]),
        (20, vec![fit_u32(253, start), (3, 2, vec![75])]),
        (20, vec![fit_u32(253, start + 1), (3, 2, vec![0])]),
        (20, vec![fit_u32(253, start + 2), (3, 2, vec![255])]),
    ]);
    let dive = parse(&bytes)?;
    assert_eq!(
        dive.samples
            .iter()
            .map(|sample| sample
                .heart_rate
                .map(divecomputer_core::units::HeartRate::beats_per_minute))
            .collect::<Vec<_>>(),
        [Some(75), None, None]
    );
    Ok(())
}

#[test]
fn fit_device_clock_selects_active_array_slot_and_preserves_utc_elapsed_time() -> Result<()> {
    let start = 0x40bd_a520;
    let local_offsets = [10000u32, 2800]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let settings = (
        2,
        vec![(0, 2, vec![1]), fit_u32(1, 10000), (2, 0x86, local_offsets)],
    );
    let bytes = fit_messages(&[
        (12, vec![(0, 0, vec![53])]),
        settings.clone(),
        (20, vec![fit_u32(253, start)]),
        (20, vec![fit_u32(253, start + 7)]),
    ]);
    let dive = parse(&bytes)?;
    assert_eq!(dive.utc_offset, Some(-7200));
    assert_eq!(dive.samples[1].time, Duration::from_secs(7));
    let utc = jiff::Timestamp::from_second(i64::from(start) + 631_065_600)
        .map_err(|_| Error::Disconnected)?;
    assert_eq!(
        dive.start,
        Some(
            jiff::tz::Offset::from_seconds(-7200)
                .map_err(|_| Error::Disconnected)?
                .to_datetime(utc)
        )
    );
    let bytes = fit_messages(&[
        (12, vec![(0, 0, vec![53])]),
        (20, vec![fit_u32(253, start)]),
        (34, vec![fit_u32(253, start), fit_u32(5, start + 3600)]),
        settings,
    ]);
    assert_eq!(parse(&bytes)?.utc_offset, Some(3600));
    Ok(())
}
#[test]
fn fit_device_clock_ignores_missing_or_nil_slots_and_rejects_malformed_arrays() -> Result<()> {
    let start = 0x40bd_a520;
    for (active, array) in [
        (Some(2), 0u32.to_le_bytes().to_vec()),
        (Some(0), u32::MAX.to_le_bytes().to_vec()),
        (None, 3600u32.to_le_bytes().to_vec()),
    ] {
        let mut fields = vec![fit_u32(1, 0), (2, 0x86, array)];
        if let Some(active) = active {
            fields.push((0, 2, vec![active]));
        }
        let bytes = fit_messages(&[
            (12, vec![(0, 0, vec![53])]),
            (20, vec![fit_u32(253, start)]),
            (2, fields),
        ]);
        assert_eq!(parse(&bytes)?.utc_offset, Some(0));
    }
    for array in [vec![0; 3], 100_000u32.to_le_bytes().to_vec()] {
        let bytes = fit_messages(&[
            (12, vec![(0, 0, vec![53])]),
            (20, vec![fit_u32(253, start)]),
            (2, vec![(0, 2, vec![0]), fit_u32(1, 0), (2, 0x86, array)]),
        ]);
        assert!(parse(&bytes).is_err());
    }
    Ok(())
}

#[test]
fn fit_session_start_position_preserves_signed_semicircles_and_zero() -> Result<()> {
    let start = 0x40bd_a520;
    for (latitude, longitude, expected) in [
        (-536_870_912i32, 1_073_741_824i32, (-45.0, 90.0)),
        (0, 0, (0.0, 0.0)),
        (1_073_741_824, i32::MIN, (90.0, -180.0)),
    ] {
        let bytes = fit_messages(&[(
            18,
            vec![
                fit_u32(2, start),
                (5, 0, vec![53]),
                (3, 0x85, latitude.to_le_bytes().to_vec()),
                (4, 0x85, longitude.to_le_bytes().to_vec()),
                // The end position must not replace the start position.
                (38, 0x85, 0i32.to_le_bytes().to_vec()),
                (39, 0x85, 0i32.to_le_bytes().to_vec()),
            ],
        )]);
        let position = parse(&bytes)?.location.ok_or(Error::Disconnected)?;
        assert_eq!((position.latitude, position.longitude), expected);
    }
    Ok(())
}
#[test]
fn fit_session_start_position_requires_a_complete_valid_pair() -> Result<()> {
    let session = |fields: FitFields| {
        let mut header = vec![fit_u32(2, 0x40bd_a520), (5, 0, vec![53])];
        header.extend(fields);
        (18, header)
    };
    for fields in [
        vec![(3, 0x85, 0i32.to_le_bytes().to_vec())],
        vec![
            (3, 0x85, 0i32.to_le_bytes().to_vec()),
            (4, 0x85, i32::MAX.to_le_bytes().to_vec()),
        ],
        vec![
            (3, 0x85, i32::MAX.to_le_bytes().to_vec()),
            (4, 0x85, 0i32.to_le_bytes().to_vec()),
        ],
    ] {
        assert!(parse(&fit_messages(&[session(fields)]))?.location.is_none());
    }
    // Never combine a latitude and longitude from separate sessions.
    let bytes = fit_messages(&[
        session(vec![(3, 0x85, 0i32.to_le_bytes().to_vec())]),
        session(vec![(4, 0x85, 0i32.to_le_bytes().to_vec())]),
    ]);
    assert!(parse(&bytes)?.location.is_none());
    for latitude in [1_073_741_825i32, -1_073_741_825i32] {
        let bytes = fit_messages(&[session(vec![
            (3, 0x85, latitude.to_le_bytes().to_vec()),
            (4, 0x85, 0i32.to_le_bytes().to_vec()),
        ])]);
        assert!(parse(&bytes).is_err());
    }
    Ok(())
}

#[test]
fn fit_watch_firmware_and_custom_water_density_are_retained() -> Result<()> {
    let bytes = fit_messages(&[
        (18, vec![fit_u32(2, 0x40bd_a520), (5, 0, vec![53])]),
        (23, vec![(0, 2, vec![0]), fit_u16(5, 1207)]),
        // A tank pod firmware version must not replace the watch's version.
        (23, vec![(0, 2, vec![1]), fit_u16(5, 9999)]),
        (258, vec![(5, 0x88, 1023.5f32.to_le_bytes().to_vec())]),
    ]);
    let dive = parse(&bytes)?;
    assert_eq!(dive.device.firmware.as_deref(), Some("12.07"));
    assert_eq!(dive.water_density, Some(1023.5));
    Ok(())
}
#[test]
fn fit_water_density_validates_type_shape_and_float_value() -> Result<()> {
    let file = |base, bytes| {
        fit_messages(&[
            (18, vec![fit_u32(2, 0x40bd_a520), (5, 0, vec![53])]),
            (258, vec![(5, base, bytes)]),
        ])
    };
    assert!(
        parse(&file(0x88, u32::MAX.to_le_bytes().to_vec()))?
            .water_density
            .is_none()
    );
    for value in [0.0f32, -1.0, f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        assert!(parse(&file(0x88, value.to_le_bytes().to_vec())).is_err());
    }
    assert!(parse(&file(0x86, 1025u32.to_le_bytes().to_vec())).is_err());
    assert!(parse(&file(0x88, vec![0; 8])).is_err());
    Ok(())
}

#[test]
fn gfdi_downloader_runs_over_registered_multilink_carriage() -> Result<()> {
    use divecomputer_protocol::garmin_descent::multilink::{Multilink, Reliability};
    use std::num::NonZeroU64;
    run(async {
        let mut registration = vec![0, 1];
        registration.extend(2u64.to_le_bytes());
        registration.extend([1, 0, 0, 0x21, 0, 1]);
        let mut identity = vec![0; 12];
        identity.extend([0, 0, 0]);
        let bytes = fit();
        let mut directory = vec![0; 16];
        directory[..4].copy_from_slice(&[7, 0, 128, 4]);
        directory[8..12].copy_from_slice(&u32::try_from(bytes.len()).unwrap().to_le_bytes());
        directory[12..16].copy_from_slice(&0x40bd_a520u32.to_le_bytes());
        let mut messages = vec![
            encode_message(5024, &identity)?,
            encode_message(5050, &[0])?,
        ];
        messages.extend(chunks(0, &directory, false)?);
        messages.extend(chunks(7, &bytes, false)?);
        let mut input = VecDeque::from([registration]);
        for message in messages {
            for fragment in message.chunks(19) {
                let mut packet = vec![0x21];
                packet.extend(fragment);
                input.push_back(packet);
            }
        }
        let mut closed = vec![0, 3];
        closed.extend(2u64.to_le_bytes());
        closed.extend([1, 0, 0x21, 0]);
        input.push_back(closed);
        let link = Multilink::connect(
            Link {
                input,
                writes: vec![],
            },
            NonZeroU64::new(2).unwrap(),
            Reliability::Ordinary,
            Duration::from_secs(1),
            32,
        )
        .await?;
        let mut session = Session::connect(link, 2048, 4096, 32).await?;
        let mut records = vec![];
        session
            .download(None, 10, |raw| {
                records.push(raw);
                ControlFlow::Continue(())
            })
            .await?;
        assert_eq!(records.len(), 1);
        assert_eq!(parse(records[0].data())?.samples.len(), 2);
        let mut carriage = session.close();
        carriage.close().await?;
        let transport = carriage.into_inner();
        assert!(transport.input.is_empty());
        assert_eq!(
            transport.writes.last().unwrap().get(..2),
            Some([0, 2].as_slice())
        );
        Ok(())
    })
}
