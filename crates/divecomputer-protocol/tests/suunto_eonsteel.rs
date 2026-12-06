//! Synthetic protocol replay and SBEM fixtures derived from the public family spec.
//! No hardware captures were available. These tests prove internal protocol behavior,
//! not compatibility with a particular device/firmware.
#![cfg(feature = "suunto-eonsteel")]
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
use divecomputer_core::{
    Error, Result,
    checksum::CRC_32_ISO_HDLC,
    transport::{Clock, PacketLink},
};
use divecomputer_protocol::suunto_eonsteel::{Carriage, Session, parse};
use std::{
    collections::VecDeque,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};

fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("synthetic replay cannot wait"),
    }
}
struct NoDelay;
impl Clock for NoDelay {
    async fn sleep(&self, _: Duration) {}
}

struct Exchange {
    command: u16,
    request: Vec<u8>,
    response: Vec<u8>,
}
fn exchange(command: u16, request: &[u8], response: &[u8]) -> Exchange {
    Exchange {
        command,
        request: request.to_vec(),
        response: response.to_vec(),
    }
}
fn message(command: u16, magic: u32, sequence: u16, payload: &[u8]) -> Vec<u8> {
    let mut result = command.to_le_bytes().to_vec();
    result.extend(magic.to_le_bytes());
    result.extend(sequence.to_le_bytes());
    result.extend((payload.len() as u32).to_le_bytes());
    result.extend(payload);
    result
}
fn ble(bytes: &[u8]) -> Vec<u8> {
    let mut output = vec![0x7e];
    for byte in bytes
        .iter()
        .copied()
        .chain(CRC_32_ISO_HDLC.checksum(bytes).to_le_bytes())
    {
        if byte == 0x7e || byte == 0x7d {
            output.extend([0x7d, byte ^ 32]);
        } else {
            output.push(byte);
        }
    }
    output.push(0x7e);
    output
}
struct Replay {
    carriage: Carriage,
    script: VecDeque<Exchange>,
    output: VecDeque<Vec<u8>>,
    incoming: Vec<u8>,
    sequence: u16,
    bad_sequence: bool,
    bad_magic: bool,
    bad_crc: usize,
}
impl Replay {
    fn new(carriage: Carriage, script: Vec<Exchange>) -> Self {
        Self {
            carriage,
            script: script.into(),
            output: VecDeque::new(),
            incoming: Vec::new(),
            sequence: 0,
            bad_sequence: false,
            bad_magic: false,
            bad_crc: 0,
        }
    }
    fn respond(&mut self, bytes: &[u8]) {
        let item = self.script.pop_front().expect("unexpected extra request");
        let magic = if self.sequence == 0 { 1 } else { 0x1234_0005 };
        assert_eq!(
            bytes,
            message(item.command, magic, self.sequence, &item.request)
        );
        let response_magic = if self.bad_magic && self.sequence != 0 {
            0xaaaa_000a
        } else {
            0x1234_000a
        };
        let sequence = self.sequence.wrapping_add(u16::from(self.bad_sequence));
        let reply = message(item.command, response_magic, sequence, &item.response);
        match self.carriage {
            Carriage::Hid => {
                for bytes in reply.chunks(62) {
                    let mut packet = vec![0x3f, bytes.len() as u8];
                    packet.extend(bytes);
                    packet.resize(64, 0);
                    self.output.push_back(packet);
                }
            }
            Carriage::Ble => {
                let mut wire = ble(&reply);
                if self.bad_crc > 0 {
                    wire[1] ^= 1;
                    self.bad_crc -= 1;
                    self.sequence = self.sequence.wrapping_sub(1);
                }
                // Deliberately split headers and escaped bytes across notifications.
                for bytes in wire.chunks(3) {
                    self.output.push_back(bytes.to_vec());
                }
            }
            _ => panic!("unsupported test carriage"),
        }
        self.sequence = self.sequence.wrapping_add(1);
    }
    fn done(&self) {
        assert!(self.script.is_empty());
        assert!(self.output.is_empty());
    }
}
impl PacketLink for Replay {
    fn max_packet_len(&self) -> usize {
        match self.carriage {
            Carriage::Hid => 64,
            Carriage::Ble => 20,
            _ => panic!("unsupported test carriage"),
        }
    }
    async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        match self.carriage {
            Carriage::Hid => {
                assert_eq!(bytes.len(), 64);
                assert_eq!(bytes[0], 0x3f);
                self.respond(&bytes[2..2 + bytes[1] as usize]);
            }
            Carriage::Ble => {
                assert!(bytes.len() <= 20);
                self.incoming.extend(bytes);
                if self.incoming.last() == Some(&0x7e) && self.incoming.len() > 1 {
                    let wire = std::mem::take(&mut self.incoming);
                    let mut decoded = Vec::new();
                    let mut escaped = false;
                    for &byte in &wire[1..wire.len() - 1] {
                        if escaped {
                            decoded.push(byte ^ 32);
                            escaped = false;
                        } else if byte == 0x7d {
                            escaped = true;
                        } else {
                            decoded.push(byte);
                        }
                    }
                    let content = &decoded[..decoded.len() - 4];
                    assert_eq!(
                        &decoded[decoded.len() - 4..],
                        CRC_32_ISO_HDLC.checksum(content).to_le_bytes()
                    );
                    self.respond(content);
                }
            }
            _ => panic!("unsupported test carriage"),
        }
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.output.pop_front().ok_or(Error::Timeout)
    }
    async fn purge(&mut self) -> Result<()> {
        self.output.clear();
        Ok(())
    }
}
fn version() -> Vec<u8> {
    let mut version = vec![0; 48];
    version[16..24].copy_from_slice(b"12345678");
    version[32..36].copy_from_slice(&0x0102_0304_u32.to_be_bytes());
    version
}
fn path(name: &str) -> Vec<u8> {
    let mut p = vec![0; 4];
    p.extend(name.as_bytes());
    p.push(0);
    p
}
fn directory(names: &[(u32, &str)], last: bool) -> Vec<u8> {
    let mut bytes = (names.len() as u32).to_le_bytes().to_vec();
    bytes.extend(u32::from(last).to_le_bytes());
    for (kind, name) in names {
        bytes.extend(kind.to_le_bytes());
        bytes.extend((name.len() as u32).to_le_bytes());
        bytes.extend(name.as_bytes());
        bytes.push(0);
    }
    bytes
}
fn download_script(file: &[u8]) -> Vec<Exchange> {
    let mut stat = vec![0; 4];
    stat.extend((file.len() as u32).to_le_bytes());
    let mut script = vec![
        exchange(0, &[2, 0, 42, 0], &version()),
        exchange(0x0810, &path("0:/dives"), &[]),
        exchange(
            0x0910,
            &[],
            &directory(
                &[(1, "00000001.LOG"), (2, "ignore"), (1, "5F8A1B2C.LOG")],
                false,
            ),
        ),
        exchange(0x0910, &[], &directory(&[], true)),
        exchange(0x0a10, &[], &[]),
        exchange(0x0010, &path("0:/dives/5F8A1B2C.LOG"), &[]),
        exchange(0x0710, &[], &stat),
    ];
    for bytes in file.chunks(1024) {
        let mut request = 1234u32.to_le_bytes().to_vec();
        request.extend((bytes.len() as u32).to_le_bytes());
        let mut response = request.clone();
        response.extend(bytes);
        script.push(exchange(0x0110, &request, &response));
    }
    script.push(exchange(0x0510, &[], &[]));
    script
}
#[test]
fn synthetic_hid_and_ble_download_replay() -> Result<()> {
    for carriage in [Carriage::Hid, Carriage::Ble] {
        let file = sbem();
        let replay = Replay::new(carriage, download_script(&file));
        let mut session = Session::new(replay, NoDelay, carriage);
        let identity = run(session.identify())?;
        assert_eq!(identity.serial, "12345678");
        assert_eq!(identity.firmware, 0x0102_0304);
        let mut dives = Vec::new();
        run(
            session.download(&identity, Some(&1u32.to_le_bytes()), |dive| {
                dives.push(dive);
                ControlFlow::Continue(())
            }),
        )?;
        assert_eq!(dives.len(), 1);
        assert_eq!(dives[0].fingerprint(), 0x5f8a_1b2c_u32.to_le_bytes());
        assert_eq!(&dives[0].data()[4..], file);
        assert_eq!(parse(dives[0].data())?.samples.len(), 2);
        session.close().done();
    }
    Ok(())
}
#[test]
fn callback_break_stops_before_next_open() -> Result<()> {
    let file = sbem();
    let replay = Replay::new(Carriage::Hid, download_script(&file));
    let mut session = Session::new(replay, NoDelay, Carriage::Hid);
    let identity = run(session.identify())?;
    run(session.download(&identity, None, |_| ControlFlow::Break(())))?;
    session.close().done();
    Ok(())
}
#[test]
fn fingerprint_stops_before_opening_known_dive() -> Result<()> {
    let mut script = download_script(&sbem());
    script.truncate(5);
    let mut session = Session::new(Replay::new(Carriage::Ble, script), NoDelay, Carriage::Ble);
    let identity = run(session.identify())?;
    run(
        session.download(&identity, Some(&0x5f8a_1b2c_u32.to_le_bytes()), |_| {
            panic!("known dive delivered")
        }),
    )?;
    session.close().done();
    Ok(())
}
#[test]
fn malformed_session_headers_and_crc_are_rejected() -> Result<()> {
    for (bad_sequence, bad_crc) in [(true, false), (false, true)] {
        let mut replay = Replay::new(
            Carriage::Ble,
            (0..if bad_crc { 3 } else { 1 })
                .map(|_| exchange(0, &[2, 0, 42, 0], &version()))
                .collect(),
        );
        replay.bad_sequence = bad_sequence;
        replay.bad_crc = if bad_crc { 3 } else { 0 };
        let mut session = Session::new(replay, NoDelay, Carriage::Ble);
        assert!(run(session.identify()).is_err());
        assert!(run(session.identify()).is_err());
    }
    let mut replay = Replay::new(
        Carriage::Hid,
        vec![
            exchange(0, &[2, 0, 42, 0], &version()),
            exchange(0x0810, &path("0:/dives"), &[]),
        ],
    );
    replay.bad_magic = true;
    let mut session = Session::new(replay, NoDelay, Carriage::Hid);
    let identity = run(session.identify())?;
    assert!(run(session.download(&identity, None, |_| ControlFlow::Continue(()))).is_err());
    Ok(())
}

fn descriptor(file: &mut Vec<u8>, id: u16, text: &str) {
    let size = text.len() + 3;
    file.push(0);
    if size < 255 {
        file.push(size as u8);
    } else {
        file.push(255);
        file.extend((size as u32).to_le_bytes());
    }
    file.extend(id.to_le_bytes());
    file.extend(text.as_bytes());
    file.push(0);
}
fn field(file: &mut Vec<u8>, id: u16, bytes: &[u8]) {
    if id < 255 {
        file.push(id as u8);
    } else {
        file.push(255);
        file.extend(id.to_le_bytes());
    }
    if bytes.len() < 255 {
        file.push(bytes.len() as u8);
    } else {
        file.push(255);
        file.extend((bytes.len() as u32).to_le_bytes());
    }
    file.extend(bytes);
}
fn scalar(file: &mut Vec<u8>, id: u16, path: &str, format: &str) {
    descriptor(
        file,
        id,
        &format!("<PTH>sml.DeviceLog.{path}\n<FRM>{format}"),
    );
}
fn sbem() -> Vec<u8> {
    let mut file = b"SBEM\0\0\0\0".to_vec();
    scalar(&mut file, 1, "Header.Duration", "uint32");
    field(&mut file, 1, &12u32.to_le_bytes());
    scalar(&mut file, 2, "Header.PauseDuration", "uint32");
    field(&mut file, 2, &2u32.to_le_bytes());
    scalar(
        &mut file,
        3,
        "Header.Diving.Gases+Gas.State",
        "enum:7=Diluent,9=Primary",
    );
    field(&mut file, 3, &[7]);
    scalar(
        &mut file,
        4,
        "Header.Diving.Gases.Gas.Oxygen",
        "uint8,precision=2",
    );
    field(&mut file, 4, &[21]);
    scalar(
        &mut file,
        5,
        "Header.Diving.Gases.Gas.Helium",
        "uint8,precision=2",
    );
    field(&mut file, 5, &[0]);
    scalar(&mut file, 6, "Samples+Sample.Time", "duint16,precision=3");
    scalar(
        &mut file,
        7,
        "Samples.Sample.Depth",
        "uint16,precision=2,nillable=65535",
    );
    scalar(
        &mut file,
        8,
        "Samples.Sample.Temperature",
        "int16,precision=2,nillable=-3000",
    );
    scalar(
        &mut file,
        9,
        "Samples.Sample.NoDecTime",
        "int16,nillable=-1",
    );
    descriptor(&mut file, 300, "<GRP>6,7,8,9");
    let mut sample = 1000u16.to_le_bytes().to_vec();
    sample.extend(1234u16.to_le_bytes());
    sample.extend((-12i16).to_le_bytes());
    sample.extend(15i16.to_le_bytes());
    field(&mut file, 300, &sample);
    // Replacing an ID changes subsequent records. A second sample uses the same group.
    scalar(
        &mut file,
        8,
        "Samples.Sample.Temperature",
        "int16,nillable=-3000",
    );
    let mut sample = 2000u16.to_le_bytes().to_vec();
    sample.extend(u16::MAX.to_le_bytes());
    sample.extend((-3000i16).to_le_bytes());
    sample.extend((-1i16).to_le_bytes());
    field(&mut file, 300, &sample);
    file
}
fn raw(file: &[u8]) -> Vec<u8> {
    let mut raw = 0x5f8a_1b2c_u32.to_le_bytes().to_vec();
    raw.extend(file);
    raw
}
#[test]
fn synthetic_sbem_descriptor_groups_and_sentinels() -> Result<()> {
    let dive = parse(&raw(&sbem()))?;
    assert_eq!(
        dive.start,
        Some(jiff::civil::date(2020, 10, 16).at(22, 14, 4, 0))
    );
    assert_eq!(dive.utc_offset, None);
    assert_eq!(dive.duration, Some(Duration::from_secs(10)));
    assert_eq!(
        dive.max_depth.map(divecomputer_core::units::Depth::metres),
        Some(12.34)
    );
    assert_eq!(dive.samples[0].time, Duration::from_secs(1));
    assert_eq!(dive.samples[1].time, Duration::from_secs(3));
    assert_eq!(
        dive.samples[0]
            .temperature
            .map(divecomputer_core::units::Temperature::celsius),
        Some(-1.2)
    );
    assert!(dive.samples[1].depth.is_none());
    assert!(dive.samples[1].temperature.is_none());
    assert_eq!(dive.gas_mixes[0].oxygen.percent(), 21.0);
    assert_eq!(
        dive.gas_mixes[0].usage,
        Some(divecomputer_core::dive::GasUsage::Diluent)
    );
    Ok(())
}
#[test]
fn sbem_all_truncations_are_panic_free() {
    let data = raw(&sbem());
    for end in 0..data.len() {
        let _ = parse(&data[..end]);
    }
    for offset in 0..data.len() {
        for byte in [0, 0xff, 0x7e] {
            let mut bad = data.clone();
            bad[offset] = byte;
            let _ = parse(&bad);
        }
    }
}
#[test]
fn rejects_recursive_unknown_and_truncated_sbem_records() {
    for group in ["<GRP>1", "<GRP>42"] {
        let mut file = b"SBEM\0\0\0\0".to_vec();
        descriptor(&mut file, 1, group);
        field(&mut file, 1, &[]);
        assert!(parse(&raw(&file)).is_err());
    }
    let mut file = b"SBEM\0\0\0\0".to_vec();
    scalar(&mut file, 1, "Samples+Sample.Time", "uint16");
    field(&mut file, 1, &[0]);
    assert!(parse(&raw(&file)).is_err());
    assert!(parse(b"\0\0\0\0SBEM").is_err());
}

#[test]
fn bad_ble_crc_retries_same_sequence_then_recovers() -> Result<()> {
    let mut replay = Replay::new(
        Carriage::Ble,
        vec![
            exchange(0, &[2, 0, 42, 0], &version()),
            exchange(0, &[2, 0, 42, 0], &version()),
        ],
    );
    replay.bad_crc = 1;
    let mut session = Session::new(replay, NoDelay, Carriage::Ble);
    assert_eq!(run(session.identify())?.serial, "12345678");
    session.close().done();
    Ok(())
}

#[test]
fn rejects_malformed_directory_and_still_closes_it() -> Result<()> {
    let mut missing_nul = directory(&[(1, "12345678.LOG")], true);
    missing_nul.pop();
    let mut trailing = directory(&[], true);
    trailing.push(0);
    for listing in [
        directory(&[(1, "../bad.LOG")], true),
        missing_nul,
        trailing,
        directory(&[], false),
    ] {
        let script = vec![
            exchange(0, &[2, 0, 42, 0], &version()),
            exchange(0x0810, &path("0:/dives"), &[]),
            exchange(0x0910, &[], &listing),
            exchange(0x0a10, &[], &[]),
        ];
        let mut session = Session::new(Replay::new(Carriage::Hid, script), NoDelay, Carriage::Hid);
        let identity = run(session.identify())?;
        assert!(
            run(session.download(&identity, None, |_| panic!("malformed dive delivered"))).is_err()
        );
        session.close().done();
    }
    Ok(())
}

#[test]
fn rejects_premature_eof_and_wrong_file_read_token() -> Result<()> {
    for reply in [
        vec![0xd2, 4, 0, 0, 0, 0, 0, 0],
        vec![0xd3, 4, 0, 0, 1, 0, 0, 0, 0],
        vec![0xd2, 4, 0, 0, 2, 0, 0, 0, 0],
    ] {
        let mut script = download_script(&[0]);
        script[7].response = reply;
        let mut session = Session::new(Replay::new(Carriage::Hid, script), NoDelay, Carriage::Hid);
        let identity = run(session.identify())?;
        assert!(
            run(session.download(&identity, None, |_| panic!("truncated file delivered"))).is_err()
        );
        session.close().done();
    }
    Ok(())
}

#[test]
fn synthetic_pressure_deco_events_and_setpoint() -> Result<()> {
    let mut file = sbem();
    scalar(
        &mut file,
        10,
        "Samples.Sample.Cylinders+Cylinder.GasNumber",
        "uint8",
    );
    field(&mut file, 10, &[1]);
    scalar(
        &mut file,
        11,
        "Samples.Sample.Cylinders.Cylinder.Pressure",
        "uint16",
    );
    field(&mut file, 11, &20_000u16.to_le_bytes());
    scalar(&mut file, 12, "Samples.Sample.Ceiling", "uint16");
    field(&mut file, 12, &300u16.to_le_bytes());
    scalar(
        &mut file,
        13,
        "Samples.Sample.Events+GasSwitch.GasNumber",
        "uint16",
    );
    field(&mut file, 13, &1u16.to_le_bytes());
    scalar(
        &mut file,
        14,
        "Samples.Sample.Events+State.Type",
        "enum:37=Closed Circuit Mode",
    );
    field(&mut file, 14, &[37]);
    scalar(&mut file, 15, "Samples.Sample.Events.State.Active", "bool");
    field(&mut file, 15, &[1]);
    scalar(&mut file, 16, "Header.Diving.HighSetPoint", "uint32");
    field(&mut file, 16, &130_000u32.to_le_bytes());
    scalar(
        &mut file,
        17,
        "Samples.Sample.Events.SetPoint.Type",
        "enum:7=High,8=Low,9=Custom",
    );
    field(&mut file, 17, &[7]);
    let dive = parse(&raw(&file))?;
    assert_eq!(dive.samples[1].pressures[0].pressure.bar(), 200.0);
    assert_eq!(
        dive.tanks[0]
            .begin_pressure
            .map(divecomputer_core::units::Pressure::bar),
        Some(200.0)
    );
    assert_eq!(
        dive.samples[1]
            .setpoint
            .map(divecomputer_core::units::Pressure::bar),
        Some(1.3)
    );
    assert_eq!(
        dive.samples[1]
            .ceiling
            .map(divecomputer_core::units::Depth::metres),
        Some(3.0)
    );
    assert_eq!(dive.samples[1].deco, None);
    assert_eq!(dive.events.len(), 2);
    assert_eq!(
        dive.events[0].kind,
        divecomputer_core::dive::EventKind::GasSwitch { gas_mix: 0 }
    );
    assert_eq!(
        dive.mode,
        Some(divecomputer_core::dive::DiveMode::ClosedCircuit)
    );
    // An out-of-range gas reference must never index the gas vector.
    field(&mut file, 13, &2u16.to_le_bytes());
    assert!(parse(&raw(&file)).is_err());
    Ok(())
}

#[test]
fn extended_lengths_unknown_fields_and_nested_groups() -> Result<()> {
    let mut file = b"SBEM\0\0\0\0".to_vec();
    let path = format!("Header.Unrecognized{}", "x".repeat(260));
    scalar(&mut file, 510, &path, "utf8");
    field(&mut file, 510, &vec![b'x'; 300]);
    scalar(&mut file, 1, "Samples+Sample.Time", "duint16");
    scalar(&mut file, 2, "Samples.Sample.Depth", "uint16");
    descriptor(&mut file, 3, "<GRP>1,2");
    descriptor(&mut file, 4, "<GRP>3");
    field(&mut file, 4, &[0xe8, 3, 0x7e, 0x7d]);
    let dive = parse(&raw(&file))?;
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(
        dive.samples[0]
            .depth
            .map(divecomputer_core::units::Depth::metres),
        Some(321.26)
    );
    Ok(())
}

#[test]
fn rejects_exponentially_expanding_descriptor_graph() {
    let mut file = b"SBEM\0\0\0\0".to_vec();
    descriptor(&mut file, 1, "<PTH>Unknown\n<FRM>uint8");
    for id in 2..=30u16 {
        let member = id - 1;
        descriptor(&mut file, id, &format!("<GRP>{member},{member}"));
    }
    file.extend_from_slice(&[30, 0]);
    let mut raw = 0u32.to_le_bytes().to_vec();
    raw.extend(file);
    assert!(parse(&raw).is_err());
}

#[test]
fn gas_edit_events_preserve_operation_and_index_without_mutating_header_gases() -> Result<()> {
    use divecomputer_core::dive::EventKind;
    let mut file = sbem();
    scalar(
        &mut file,
        20,
        "Samples.Sample.Events+GasEdit.InsertGasNumber",
        "uint16",
    );
    scalar(
        &mut file,
        21,
        "Samples.Sample.Events+GasEdit.RemoveGasNumber",
        "uint16",
    );
    scalar(
        &mut file,
        22,
        "Samples.Sample.Events.GasSwitch.GasNumber",
        "uint16",
    );
    field(&mut file, 20, &2u16.to_le_bytes());
    field(&mut file, 21, &1u16.to_le_bytes());
    field(&mut file, 6, &1000u16.to_le_bytes());
    field(&mut file, 7, &500u16.to_le_bytes());
    field(&mut file, 22, &1u16.to_le_bytes());
    let dive = parse(&raw(&file))?;
    assert_eq!(dive.gas_mixes.len(), 1);
    assert_eq!(dive.events.len(), 3);
    assert_eq!(
        dive.events[0].kind,
        EventKind::Vendor {
            code: 20 << 16,
            value: 2
        }
    );
    assert_eq!(
        dive.events[1].kind,
        EventKind::Vendor {
            code: 21 << 16,
            value: 1
        }
    );
    assert_eq!(dive.events[2].kind, EventKind::GasSwitch { gas_mix: 0 });
    assert_eq!(
        dive.samples[2]
            .depth
            .map(divecomputer_core::units::Depth::metres),
        Some(5.0)
    );
    scalar(
        &mut file,
        20,
        "Samples.Sample.Events+GasEdit.InsertGasNumber",
        "uint32",
    );
    field(&mut file, 20, &65_536u32.to_le_bytes());
    assert!(parse(&raw(&file)).is_err());
    Ok(())
}

#[test]
fn custom_setpoint_configuration_waits_for_explicit_selection() -> Result<()> {
    use divecomputer_core::units::Pressure;
    let mut file = sbem();
    scalar(&mut file, 20, "Header.Diving.LowSetPoint", "uint32");
    scalar(&mut file, 21, "Header.Diving.HighSetPoint", "uint32");
    scalar(
        &mut file,
        22,
        "Samples.Sample.Events.SetPoint.Type",
        "enum:7=High,8=Low,9=Custom,10=Unrecognized",
    );
    scalar(
        &mut file,
        23,
        "Samples.Sample.Events.Events.SetPoint.PO2",
        "uint32",
    );
    field(&mut file, 20, &70_000u32.to_le_bytes());
    field(&mut file, 21, &130_000u32.to_le_bytes());
    field(&mut file, 22, &[7]);
    field(&mut file, 23, &110_000u32.to_le_bytes());
    assert_eq!(
        parse(&raw(&file))?.samples[1].setpoint.map(Pressure::bar),
        Some(1.3)
    );
    field(&mut file, 6, &1000u16.to_le_bytes());
    field(&mut file, 22, &[9]);
    field(&mut file, 23, &120_000u32.to_le_bytes());
    field(&mut file, 22, &[10]);
    assert_eq!(
        parse(&raw(&file))?.samples[2].setpoint.map(Pressure::bar),
        Some(1.1)
    );
    field(&mut file, 6, &1000u16.to_le_bytes());
    field(&mut file, 22, &[8]);
    field(&mut file, 6, &1000u16.to_le_bytes());
    field(&mut file, 22, &[9]);
    let dive = parse(&raw(&file))?;
    assert_eq!(dive.samples[3].setpoint.map(Pressure::bar), Some(0.7));
    assert_eq!(dive.samples[4].setpoint.map(Pressure::bar), Some(1.2));
    Ok(())
}

#[test]
fn recorded_ceiling_is_independent_of_ndl_and_never_invents_a_stop() -> Result<()> {
    use divecomputer_core::{dive::Deco, units::Depth};
    let mut file = sbem();
    scalar(&mut file, 12, "Samples.Sample.Ceiling", "uint16");
    field(&mut file, 12, &600u16.to_le_bytes());
    field(&mut file, 6, &1000u16.to_le_bytes());
    field(&mut file, 12, &0u16.to_le_bytes());
    field(&mut file, 9, &12i16.to_le_bytes());
    field(&mut file, 6, &1000u16.to_le_bytes());
    field(&mut file, 12, &u16::MAX.to_le_bytes());
    field(&mut file, 6, &1000u16.to_le_bytes());
    field(&mut file, 12, &300u16.to_le_bytes());
    field(&mut file, 9, &5i16.to_le_bytes());
    let dive = parse(&raw(&file))?;
    assert_eq!(dive.samples[1].ceiling.map(Depth::metres), Some(6.0));
    assert_eq!(dive.samples[1].deco, None);
    assert_eq!(dive.samples[2].ceiling.map(Depth::metres), Some(0.0));
    assert_eq!(
        dive.samples[2].deco,
        Some(Deco::Ndl {
            time: Duration::from_secs(720)
        })
    );
    assert_eq!(dive.samples[3].ceiling, None);
    assert_eq!(dive.samples[3].deco, None);
    assert_eq!(dive.samples[4].ceiling.map(Depth::metres), Some(3.0));
    assert_eq!(
        dive.samples[4].deco,
        Some(Deco::Ndl {
            time: Duration::from_secs(300)
        })
    );
    Ok(())
}
