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

fn apnea_lap(index: u16, start: u32, end: u32) -> FitMessage {
    (
        19,
        vec![
            fit_u16(254, index),
            fit_u32(2, start),
            fit_u32(253, end),
            fit_u32(7, (end.saturating_sub(start)) * 1000),
            (3, 0x85, 0i32.to_le_bytes().to_vec()),
            (4, 0x85, 0i32.to_le_bytes().to_vec()),
        ],
    )
}
fn apnea_summary(reference: u16, index: u16, number: u32, depth: u32) -> FitMessage {
    (
        268,
        vec![
            fit_u16(0, reference),
            fit_u16(1, index),
            fit_u32(10, number),
            fit_u32(3, depth),
            fit_u32(11, 9000),
        ],
    )
}
fn apnea_messages() -> Vec<FitMessage> {
    let start = 0x40bd_a520;
    let mut messages = vec![
        (12, vec![(0, 0, vec![53]), (1, 0, vec![56])]),
        (
            18,
            vec![
                fit_u32(2, start),
                (6, 0, vec![56]),
                fit_u32(7, 99000),
                fit_u32(156, 999),
                (150, 1, vec![5]),
            ],
        ),
        pod(123, "apnea pod\0"),
    ];
    for seconds in [0, 10, 15, 20, 25, 30, 35, 40, 45] {
        messages.push((
            20,
            vec![fit_u32(253, start + seconds), fit_u32(92, seconds * 1000)],
        ));
        messages.push((
            21,
            vec![
                fit_u32(253, start + seconds),
                (0, 0, vec![56]),
                fit_u32(3, 37),
            ],
        ));
        messages.push((
            319,
            vec![
                fit_u32(253, start + seconds),
                (0, 0x8c, 123u32.to_le_bytes().to_vec()),
                fit_u16(1, 20000 - u16::try_from(seconds).unwrap_or(0) * 100),
            ],
        ));
    }
    messages.extend([
        apnea_lap(0, start + 10, start + 20),
        apnea_summary(19, 0, 41, 12000),
        apnea_lap(1, start + 30, start + 40),
        apnea_summary(19, 1, 42, 17000),
        apnea_summary(18, 0, 999, 99000),
        (
            323,
            vec![
                (0, 0x8c, 123u32.to_le_bytes().to_vec()),
                fit_u16(1, 25000),
                fit_u16(2, 1000),
            ],
        ),
        (
            34,
            vec![fit_u32(253, start + 45), fit_u32(5, start + 45 + 3600)],
        ),
    ]);
    messages
}
#[test]
fn indexed_apnea_laps_rebase_profiles_and_keep_only_matching_metadata() -> Result<()> {
    use divecomputer_protocol::garmin_descent::parse_dives;
    let bytes = fit_messages(&apnea_messages());
    let aggregate = parse(&bytes)?;
    let dives = parse_dives(&bytes, 2)?;
    assert_eq!(dives.len(), 2);
    assert_eq!(aggregate.number, Some(999));
    for (index, dive) in dives.iter().enumerate() {
        assert_eq!(dive.number, Some(41 + u32::try_from(index).unwrap_or(0)));
        assert_eq!(
            dive.max_depth.map(divecomputer_core::units::Depth::metres),
            Some(if index == 0 { 12.0 } else { 17.0 })
        );
        assert_eq!(dive.avg_depth, None);
        assert_eq!(dive.duration, Some(Duration::from_secs(9)));
        assert_eq!(dive.min_temperature, None);
        assert_eq!(dive.utc_offset, Some(3600));
        assert_eq!(
            dive.start,
            aggregate.start.and_then(|v| v
                .checked_add(jiff::Span::new().seconds(10 + i64::try_from(index).unwrap_or(0) * 20))
                .ok())
        );
        assert_eq!(
            dive.location.map(|v| (v.latitude, v.longitude)),
            Some((0.0, 0.0))
        );
        assert_eq!(
            dive.samples
                .iter()
                .map(|s| s.time.as_secs())
                .collect::<Vec<_>>(),
            vec![0, 0, 5, 5, 10, 10]
        );
        assert_eq!(
            dive.events
                .iter()
                .map(|e| e.time.as_secs())
                .collect::<Vec<_>>(),
            vec![0, 5, 10]
        );
        assert_eq!(
            dive.tanks[0]
                .begin_pressure
                .map(divecomputer_core::units::Pressure::bar),
            Some(if index == 0 { 190.0 } else { 170.0 })
        );
        assert_eq!(
            dive.tanks[0]
                .end_pressure
                .map(divecomputer_core::units::Pressure::bar),
            Some(if index == 0 { 180.0 } else { 160.0 })
        );
        assert_eq!(dive.samples[1].pressures[0].tank, 0);
        assert_eq!(dive.device.brand.as_deref(), Some("Garmin"));
    }
    assert!(parse_dives(&bytes, 1).is_err());
    assert!(parse_dives(&bytes, 0).is_err());
    assert_eq!(parse_dives(&fit(), 1)?.len(), 1);
    Ok(())
}
#[test]
fn indexed_apnea_rejects_ambiguous_intervals_and_references() -> Result<()> {
    use divecomputer_protocol::garmin_descent::parse_dives;
    let start = 0x40bd_a520;
    for replacement in [
        apnea_lap(0, start + 30, start + 40), // duplicate index
        apnea_lap(1, start + 19, start + 40), // overlapping
        apnea_lap(1, start + 40, start + 30), // reversed
        (19, vec![fit_u16(254, 1), fit_u32(2, start + 30)]), // missing end
        apnea_lap(2, start + 30, start + 40), // unmatched reference
    ] {
        let mut messages = apnea_messages();
        let second = messages
            .iter_mut()
            .filter(|(kind, _)| *kind == 19)
            .nth(1)
            .ok_or(Error::Disconnected)?;
        *second = replacement;
        assert!(parse_dives(&fit_messages(&messages), 10).is_err());
    }
    let mut messages = apnea_messages();
    messages.push(apnea_summary(19, 0, 41, 12000));
    assert!(parse_dives(&fit_messages(&messages), 10).is_err());
    messages = apnea_messages();
    messages.push((268, vec![fit_u16(0, 19), fit_u32(3, 10000)]));
    assert!(parse_dives(&fit_messages(&messages), 10).is_err());
    messages = apnea_messages();
    messages.push((268, vec![fit_u32(3, 10000)]));
    assert!(parse_dives(&fit_messages(&messages), 10).is_err());
    Ok(())
}
#[test]
fn apnea_touching_intervals_assign_shared_timestamp_to_later_dive() -> Result<()> {
    use divecomputer_protocol::garmin_descent::parse_dives;
    let mut messages = apnea_messages();
    *messages
        .iter_mut()
        .filter(|(kind, _)| *kind == 19)
        .nth(1)
        .ok_or(Error::Disconnected)? = apnea_lap(1, 0x40bd_a520 + 20, 0x40bd_a520 + 40);
    let dives = parse_dives(&fit_messages(&messages), 2)?;
    assert_eq!(
        dives[0]
            .events
            .iter()
            .map(|e| e.time.as_secs())
            .collect::<Vec<_>>(),
        vec![0, 5]
    );
    assert_eq!(
        dives[1].events.first().map(|e| e.time),
        Some(Duration::ZERO)
    );
    Ok(())
}
#[test]
fn unindexed_apnea_stays_one_activity_and_lap_metadata_does_not_bleed() -> Result<()> {
    use divecomputer_protocol::garmin_descent::parse_dives;
    let mut messages = apnea_messages();
    messages.retain(|(kind, _)| *kind != 19 && *kind != 268);
    messages.push((268, vec![fit_u32(3, 21000), fit_u32(10, 7)]));
    let bytes = fit_messages(&messages);
    assert_eq!(parse_dives(&bytes, 1)?, vec![parse(&bytes)?]);

    let mut messages = apnea_messages();
    // Omit fields from the second lap/summary to prove the session and first lap
    // cannot supply that dive's missing metadata.
    let second = messages
        .iter_mut()
        .filter(|(kind, _)| *kind == 19)
        .nth(1)
        .ok_or(Error::Disconnected)?;
    second.1.retain(|(field, _, _)| !matches!(field, 3 | 4));
    let second = messages
        .iter_mut()
        .filter(|(kind, fields)| {
            *kind == 268
                && fields
                    .iter()
                    .any(|(field, _, value)| *field == 0 && value == &19u16.to_le_bytes())
        })
        .nth(1)
        .ok_or(Error::Disconnected)?;
    second
        .1
        .retain(|(field, _, _)| !matches!(field, 3 | 10 | 11));
    let dives = parse_dives(&fit_messages(&messages), 2)?;
    assert_eq!(dives[1].number, None);
    assert_eq!(dives[1].max_depth, None);
    assert_eq!(dives[1].location, None);
    assert_eq!(dives[1].duration, Some(Duration::from_secs(10)));
    Ok(())
}
#[test]
fn apnea_preserves_gas_switch_indices_and_sorts_lap_records() -> Result<()> {
    use divecomputer_core::dive::EventKind;
    use divecomputer_protocol::garmin_descent::parse_dives;
    let mut messages = apnea_messages();
    messages.insert(
        2,
        (
            259,
            vec![
                fit_u16(254, 5),
                (0, 2, vec![0]),
                (1, 2, vec![21]),
                (2, 0, vec![1]),
            ],
        ),
    );
    for (kind, fields) in &mut messages {
        if *kind == 21 {
            for (field, _, value) in fields {
                if *field == 0 {
                    *value = vec![57];
                }
                if *field == 3 {
                    *value = 5u32.to_le_bytes().to_vec();
                }
            }
        }
    }
    let mut laps = Vec::new();
    messages.retain(|message| {
        if message.0 == 19 {
            laps.push(message.clone());
            false
        } else {
            true
        }
    });
    messages.extend(laps.into_iter().rev());
    let dives = parse_dives(&fit_messages(&messages), 2)?;
    assert_eq!(
        dives.iter().map(|dive| dive.number).collect::<Vec<_>>(),
        vec![Some(41), Some(42)]
    );
    for dive in dives {
        assert_eq!(dive.gas_mixes.len(), 1);
        assert!(
            dive.events
                .iter()
                .all(|event| matches!(event.kind, EventKind::GasSwitch { gas_mix: 0 }))
        );
    }
    Ok(())
}

#[test]
fn apnea_ignores_unselected_lap_fields_and_keeps_unindexed_activity() -> Result<()> {
    use divecomputer_protocol::garmin_descent::parse_dives;
    let mut messages = apnea_messages();
    messages.push((19, vec![fit_u16(254, 123)]));
    assert_eq!(parse_dives(&fit_messages(&messages), 2)?.len(), 2);
    messages.retain(|(kind, fields)| {
        *kind != 268
            || !fields
                .iter()
                .any(|(id, _, bytes)| *id == 0 && bytes.as_slice() == 19u16.to_le_bytes())
    });
    assert_eq!(parse_dives(&fit_messages(&messages), 1)?.len(), 1);
    Ok(())
}
#[test]
fn apnea_accepts_compressed_lap_end_timestamp() -> Result<()> {
    use divecomputer_protocol::garmin_descent::parse_dives;
    let start = 0x40bd_a520u32;
    let mut records = vec![0x40, 0, 0, 18, 0, 3, 2, 4, 0x86, 6, 1, 0, 253, 4, 0x86, 0];
    records.extend(start.to_le_bytes());
    records.push(56);
    records.extend(start.to_le_bytes());
    records.extend([0x40, 0, 0, 20, 0, 2, 253, 4, 0x86, 92, 4, 0x86, 0]);
    records.extend((start + 10).to_le_bytes());
    records.extend(1000u32.to_le_bytes());
    // Local lap type 1, with timestamp omitted from the compressed data payload.
    records.extend([0x41, 0, 0, 19, 0, 3, 253, 4, 0x86, 254, 2, 0x84, 2, 4, 0x86]);
    records.push(0xa0 | u8::try_from((start + 20) & 31).unwrap_or(0));
    records.extend(0u16.to_le_bytes());
    records.extend((start + 10).to_le_bytes());
    records.extend([0x40, 0, 0, 12, 1, 2, 0, 2, 0x84, 1, 2, 0x84, 0, 19, 0, 0, 0]);
    let mut bytes = vec![12, 0x20, 0x54, 8];
    bytes.extend(u32::try_from(records.len()).unwrap_or(0).to_le_bytes());
    bytes.extend(b".FIT");
    bytes.extend(records);
    bytes.extend(CRC_16_ARC.checksum(&bytes).to_le_bytes());
    let dives = parse_dives(&bytes, 1)?;
    assert_eq!(dives.len(), 1);
    assert_eq!(dives[0].samples[0].time, Duration::ZERO);
    assert_eq!(
        dives[0].start,
        Some(jiff::civil::date(2024, 6, 1).at(10, 0, 10, 0))
    );
    Ok(())
}

#[test]
fn gfdi_compact_requests_preserve_reply_sequences() -> Result<()> {
    run(async {
        let mut identity = vec![0; 12];
        identity.extend([0, 0, 0]);
        let input = vec![
            encode_message(0x9f18, &identity)?,
            encode_message(0x8032, &[0])?,
            encode_message(0x852b, &[0x34, 0x12])?,
            encode_message(5000, &[0x8a, 0x13, 0, 0, 16, 0, 0, 0])?,
            encode_message(
                0x9604,
                &[
                    1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
            )?,
        ]
        .into();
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
        session
            .download(None, 10, |_| ControlFlow::Continue(()))
            .await?;
        let link = session.close();
        // Identity, configuration, protobuf and file-data replies retain the
        // sequence and compact encoding, including sequence zero after wrap.
        for (index, expected, original) in [
            (0, 0x9f00u16, 5024u16),
            (1, 0x8000, 5050),
            (7, 0x8500, 5043),
            (8, 0x9600, 5004),
        ] {
            let wire = &link.writes[index];
            let frame = divecomputer_core::cobs::decode(&wire[1..wire.len() - 1], 2048)?;
            assert_eq!(u16::from_le_bytes([frame[2], frame[3]]), expected);
            assert_eq!(u16::from_le_bytes([frame[4], frame[5]]), original);
            assert_eq!(frame[6], 0);
            assert_eq!(decode_message(&wire[1..wire.len() - 1], 2048)?.0, 5000);
        }
        Ok(())
    })
}

#[test]
fn fit_next_stop_keeps_depth_when_duration_is_missing() -> Result<()> {
    use divecomputer_core::{dive::Deco, units::Depth};
    let start = 0x40bd_a520;
    let bytes = fit_messages(&[
        (12, vec![(0, 0, vec![53])]),
        (20, vec![fit_u32(253, start), fit_u32(93, 6000)]),
        (
            20,
            vec![fit_u32(253, start + 1), fit_u32(93, 3000), fit_u32(94, 0)],
        ),
        (
            20,
            vec![fit_u32(253, start + 2), fit_u32(93, 3000), fit_u32(94, 60)],
        ),
        (
            20,
            vec![fit_u32(253, start + 3), fit_u32(93, 0), fit_u32(96, 480)],
        ),
    ]);
    let dive = parse(&bytes)?;
    assert_eq!(dive.samples.len(), 4);
    for (sample, depth, time) in [
        (&dive.samples[0], 6.0, None),
        (&dive.samples[1], 3.0, Some(Duration::ZERO)),
        (&dive.samples[2], 3.0, Some(Duration::from_secs(60))),
    ] {
        assert_eq!(
            sample.deco,
            Some(Deco::Stop {
                depth: Depth::from_metres(depth),
                time
            })
        );
        assert_eq!(sample.ceiling, None);
    }
    assert_eq!(
        dive.samples[3].deco,
        Some(Deco::Ndl {
            time: Duration::from_secs(480)
        })
    );
    Ok(())
}
