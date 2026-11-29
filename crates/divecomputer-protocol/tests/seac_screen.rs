//! Synthetic Seac serial and fragmented BLE stream fixtures, not hardware recordings.
#![cfg(feature = "seac-screen")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::unused_async_trait_impl,
    clippy::float_cmp
)]
use divecomputer_core::{
    Error, Result,
    checksum::CRC_16_IBM_3740,
    transport::{ByteStream, Clock, PacketLink, read_exact},
};
use divecomputer_protocol::seac_screen::{
    BleStream, Carriage, DownloadOutcome, Screen, decode_response, encode_request, parse,
};
use std::{
    collections::VecDeque,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
fn run<F: Future>(future: F) -> F::Output {
    match pin!(future)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("blocked replay"),
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
fn record_crc(record: &mut [u8]) {
    let crc = CRC_16_IBM_3740.checksum(&record[..62]);
    record[62..64].copy_from_slice(&crc.to_be_bytes());
}
fn dive() -> Vec<u8> {
    let mut data = vec![0; 192];
    for (record, kind) in data.chunks_exact_mut(64).zip([0xcf, 0xc0, 0xaa]) {
        record[..4].copy_from_slice(&1u32.to_le_bytes());
        record[61] = kind;
    }
    data[10..17].copy_from_slice(&[24, 23, 30, 0, 12, 6, 24]);
    data[0x26] = 1;
    data[0x44..0x48].copy_from_slice(&1u32.to_le_bytes());
    data[0x62..0x64].copy_from_slice(&2000u16.to_le_bytes());
    data[0x64..0x68].copy_from_slice(&10u32.to_le_bytes());
    data[132..136].copy_from_slice(&10u32.to_le_bytes());
    data[136..138].copy_from_slice(&2000u16.to_le_bytes());
    data[138..140].copy_from_slice(&2000u16.to_le_bytes());
    data[140] = 21;
    data[146..148].copy_from_slice(&60u16.to_le_bytes());
    data[148..150].copy_from_slice(&200u16.to_le_bytes());
    data[187] = 85;
    data[188] = 30;
    for record in data.chunks_exact_mut(64) {
        record_crc(record);
    }
    data
}
fn response(command: u16, payload: &[u8], status: u8) -> Vec<u8> {
    let mut frame = vec![0x55];
    frame.extend(((payload.len() + 7) as u16).to_be_bytes());
    frame.extend(command.to_be_bytes());
    frame.extend(payload);
    frame.push(status);
    frame.extend(CRC_16_IBM_3740.checksum(&frame).to_be_bytes());
    frame
}
struct Device {
    model: u32,
    memory: Vec<u8>,
    pending: VecDeque<u8>,
    begin: usize,
    end: usize,
    address: usize,
}
impl Device {
    fn new(model: u32) -> Self {
        let (begin, end) = if model == 16 {
            (0xa0000, 0x0040_0000)
        } else {
            (0x10000, 0x0020_0000)
        };
        let address = end - 64;
        let mut memory = vec![0xff; end];
        for (offset, byte) in dive().into_iter().enumerate() {
            let at = begin + (address - begin + offset) % (end - begin);
            memory[at] = byte;
        }
        Self {
            model,
            memory,
            pending: VecDeque::new(),
            begin,
            end,
            address,
        }
    }
}
impl ByteStream for Device {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        let count = buffer.len().min(13).min(self.pending.len());
        for byte in buffer.iter_mut().take(count) {
            *byte = self.pending.pop_front().unwrap();
        }
        Ok(count)
    }
    async fn write(&mut self, frame: &[u8]) -> Result<()> {
        if frame == [0x61] {
            return Ok(());
        }
        assert_eq!(CRC_16_IBM_3740.checksum(frame), 0);
        let command = u16::from_be_bytes([frame[3], frame[4]]);
        let base = if self.model == 16 { 0x1850 } else { 0x1840 };
        let data = match command {
            0x1833 => {
                let mut data = vec![0; 256];
                data[4..8].copy_from_slice(&self.model.to_le_bytes());
                data[16..20].copy_from_slice(&123_456_u32.to_le_bytes());
                data
            }
            0x1834 => {
                let mut data = vec![0; 256];
                let at = if self.model == 16 { 20 } else { 28 };
                data[at..at + 4].copy_from_slice(&42u32.to_le_bytes());
                data
            }
            cmd if cmd == base => [1u32.to_be_bytes(), 1u32.to_be_bytes()].concat(),
            cmd if cmd == base + 1 => (self.address as u32).to_be_bytes().to_vec(),
            cmd if cmd == base + 2 => {
                let address = u32::from_be_bytes(frame[5..9].try_into().unwrap()) as usize;
                let size = u32::from_be_bytes(frame[9..13].try_into().unwrap()) as usize;
                assert!(address >= self.begin && address + size <= self.end && size <= 2048);
                let mut data = self.memory[address..address + size].to_vec();
                if self.model != 16 {
                    data.resize(2048, 0);
                }
                data
            }
            _ => panic!("unexpected Seac command"),
        };
        self.pending.extend(response(command, &data, 9));
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        Ok(())
    }
}
#[test]
fn all_models_read_wrapped_profiles_and_numeric_fingerprints() {
    for model in [1, 2, 16] {
        run(async {
            let mut session = Screen::connect(Device::new(model), Timer, Carriage::Serial)
                .await
                .unwrap();
            let identity = session.identify().await.unwrap();
            assert_eq!(identity.model, model);
            assert_eq!(identity.serial, 123_456);
            assert_eq!(identity.firmware, 42);
            let mut dives = vec![];
            assert_eq!(
                session
                    .download(
                        None,
                        || false,
                        |dive| {
                            dives.push(dive);
                            ControlFlow::Continue(())
                        }
                    )
                    .await
                    .unwrap(),
                DownloadOutcome::Complete
            );
            assert_eq!(dives[0].data(), dive());
            let mut count = 0;
            session
                .download(
                    Some(dives[0].fingerprint()),
                    || false,
                    |_| {
                        count += 1;
                        ControlFlow::Continue(())
                    },
                )
                .await
                .unwrap();
            assert_eq!(count, 0);
            assert_eq!(
                session
                    .download(None, || true, |_| panic!("cancelled"))
                    .await
                    .unwrap(),
                DownloadOutcome::Cancelled
            );
            let _ = session.close();
        });
    }
}
#[test]
fn corrupt_newest_header_is_skipped() {
    run(async {
        let mut device = Device::new(2);
        device.memory[device.address + 1] ^= 1;
        let mut session = Screen::connect(device, Timer, Carriage::Serial)
            .await
            .unwrap();
        session.identify().await.unwrap();
        let mut count = 0;
        session
            .download(
                None,
                || false,
                |_| {
                    count += 1;
                    ControlFlow::Continue(())
                },
            )
            .await
            .unwrap();
        assert_eq!(count, 0);
    });
}
struct Packets {
    pending: VecDeque<Vec<u8>>,
    sent: Vec<Vec<u8>>,
}
impl PacketLink for Packets {
    fn max_packet_len(&self) -> usize {
        512
    }
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.sent.push(data.to_vec());
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.pending.pop_front().ok_or(Error::Timeout)
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        Ok(())
    }
}
#[test]
fn ble_adapter_concatenates_notifications_and_chunks_writes() {
    run(async {
        let expected = response(0x1840, &[0; 8], 9);
        let packets = Packets {
            pending: expected.chunks(3).map(<[u8]>::to_vec).collect(),
            sent: vec![],
        };
        let mut stream = BleStream::new(packets);
        let mut bytes = vec![0; expected.len()];
        read_exact(&mut stream, &mut bytes, Duration::from_secs(6))
            .await
            .unwrap();
        assert_eq!(bytes, expected);
        stream.write(&[0; 600]).await.unwrap();
        let packets = stream.into_inner();
        assert_eq!(
            packets.sent.iter().map(Vec::len).collect::<Vec<_>>(),
            [244, 244, 112]
        );
    });
}
#[test]
fn parser_checks_record_crc_dates_gases_and_tank_variant() {
    let data = dive();
    let tablet = parse(&data, 16).unwrap();
    assert_eq!(tablet.start.unwrap().day(), 13);
    assert_eq!(tablet.start.unwrap().hour(), 5);
    assert_eq!(tablet.start.unwrap().minute(), 15);
    assert_eq!(tablet.utc_offset, Some(20700));
    assert_eq!(tablet.samples[0].time, Duration::from_secs(10));
    assert_eq!(tablet.samples[0].pressures[0].pressure.bar(), 200.0);
    assert_eq!(
        parse(&data, 2).unwrap().samples[0].pressures,
        [] as [divecomputer_core::dive::TankPressure; 0]
    );
    for offset in [0, 61, 62, 64, 128, 189] {
        let mut bad = data.clone();
        bad[offset] ^= 1;
        assert!(parse(&bad, 16).is_err());
    }
    let mut bad = data;
    bad[10] = 42;
    record_crc(&mut bad[..64]);
    assert!(parse(&bad, 16).is_err());
}
#[test]
fn codec_vectors_naks_and_malformed_lengths() {
    assert_eq!(
        encode_request(0x1833, &[]).unwrap(),
        [0x55, 0, 6, 0x18, 0x33, 0x19, 0x23]
    );
    let frame = response(0x1840, &[2], 0x30);
    assert!(matches!(
        decode_response(&frame, 0x1840, 8),
        Err(Error::Rejected { code: 2, .. })
    ));
    let mut frame = response(0x1840, &[0; 8], 9);
    assert!(decode_response(&frame, 0x1840, 8).is_ok());
    frame[5] ^= 1;
    assert!(decode_response(&frame, 0x1840, 8).is_err());
}

#[test]
fn header_modes_and_sample_clock_validation() {
    for (mode, expected) in [
        (1, divecomputer_core::dive::DiveMode::OpenCircuit),
        (2, divecomputer_core::dive::DiveMode::Gauge),
        (3, divecomputer_core::dive::DiveMode::Freedive),
    ] {
        let mut bytes = dive();
        bytes[0x26] = mode;
        record_crc(&mut bytes[..64]);
        assert_eq!(parse(&bytes, 2).unwrap().mode, Some(expected));
    }
    let mut bytes = dive();
    let mut sample = bytes[128..].to_vec();
    sample[4..8].copy_from_slice(&9u32.to_le_bytes());
    record_crc(&mut sample);
    bytes.extend(sample);
    bytes[0x44..0x48].copy_from_slice(&2u32.to_le_bytes());
    record_crc(&mut bytes[64..128]);
    assert!(parse(&bytes, 16).is_err());
}
