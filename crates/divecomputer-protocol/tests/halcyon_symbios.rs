//! Synthetic specification-derived handset/HUD transfers and type-length records.
#![cfg(feature = "halcyon-symbios")]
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
    checksum::CRC_8_SMBUS,
    transport::{Clock, PacketLink},
};
use divecomputer_protocol::halcyon_symbios::{
    DownloadOutcome, Symbios, decode_response, encode_request, parse,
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
fn record(kind: u8, size: usize) -> Vec<u8> {
    let mut bytes = vec![0; size];
    bytes[0] = kind;
    bytes[1] = size as u8;
    bytes
}
fn log(model: u8) -> Vec<u8> {
    let mut header = record(1, 64);
    header[2] = model;
    header[5..8].copy_from_slice(&[1, 2, 3]);
    header[10] = 10;
    header[13] = 1;
    header[14] = 2;
    header[16..18].copy_from_slice(&1000u16.to_le_bytes());
    header[18..20].copy_from_slice(&12u16.to_le_bytes());
    header[28..32].copy_from_slice(&123_456_u32.to_le_bytes());
    let mut data = header;
    data.extend([15, 4, 1, 12]);
    data.extend([17, 8, 0, 32, 0, 0, 0, 0]);
    data.extend([2, 4, 32, 0]);
    data.extend([3, 4, 0xe8, 3]);
    data.extend([4, 4, 200, 0]);
    let mut tank = record(6, 12);
    tank[2] = 0;
    tank[6..8].copy_from_slice(&2000u16.to_le_bytes());
    tank[8..10].copy_from_slice(&33u16.to_le_bytes());
    data.extend(tank);
    let mut tank = record(18, 8);
    tank[2] = 33;
    tank[6..8].copy_from_slice(&19900u16.to_le_bytes());
    data.extend(tank);
    data.extend([9, 8, 100, 110, 120, 0, 1, 0]);
    let mut oxygen = record(13, 12);
    oxygen[2..5].copy_from_slice(&[130, 140, 150]);
    oxygen[8..10].copy_from_slice(&1000u16.to_le_bytes());
    oxygen[10..12].copy_from_slice(&34u16.to_le_bytes());
    data.extend(oxygen);
    data.extend([11, 4, 30, 85]);
    let mut gps = record(8, 12);
    gps[4..8].copy_from_slice(&1_000_000_i32.to_le_bytes());
    gps[8..12].copy_from_slice(&2_000_000_i32.to_le_bytes());
    data.extend(gps);
    let mut deco = record(10, 16);
    deco[2] = 20;
    deco[4] = 15;
    deco[8..10].copy_from_slice(&30u16.to_le_bytes());
    data.extend(deco);
    data.extend([21, 8, 0, 0, 0, 0, 90, 0]);
    data.extend(record(7, 68));
    data.extend([3, 4, 0xd0, 7]);
    data.extend([4, 4, 180, 0]);
    let mut footer = record(12, 16);
    footer[8..12].copy_from_slice(&20u32.to_le_bytes());
    data.extend(footer);
    data.extend([0xe0, 3, 5]);
    data
}
fn response(command: u8, status: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![command | 0x80, status];
    frame.extend(payload);
    frame.push(CRC_8_SMBUS.checksum(&frame[1..]));
    frame
}
struct Device {
    model: u8,
    pending: VecDeque<Vec<u8>>,
    object: Vec<u8>,
    offset: usize,
    block: u8,
    corrupt_once: bool,
    empty: bool,
    naks: usize,
}
impl Device {
    fn new(model: u8) -> Self {
        Self {
            model,
            pending: VecDeque::new(),
            object: vec![],
            offset: 0,
            block: 0,
            corrupt_once: true,
            empty: false,
            naks: 0,
        }
    }
    fn send_block(&mut self) {
        let end = (self.offset + 200).min(self.object.len());
        let sequence = (self.offset / 200 + 1) as u16;
        let id = sequence | if end == self.object.len() { 0x8000 } else { 0 };
        let mut payload = id.to_le_bytes().to_vec();
        payload.extend(&self.object[self.offset..end]);
        let mut frame = response(self.block, 6, &payload);
        if self.corrupt_once {
            self.corrupt_once = false;
            *frame.last_mut().unwrap() ^= 1;
        }
        self.pending.push_back(frame);
    }
}
impl PacketLink for Device {
    fn max_packet_len(&self) -> usize {
        260
    }
    async fn send(&mut self, frame: &[u8]) -> Result<()> {
        let command = frame[0];
        match command {
            1 => {
                let mut status = vec![0; 20];
                status[..4].copy_from_slice(&123_456_u32.to_le_bytes());
                status[5] = self.model;
                status[16..19].copy_from_slice(&[1, 2, 3]);
                self.pending.push_back(response(1, 6, &status));
            }
            4 | 5 => {
                if self.empty {
                    self.pending.push_back(response(command, 0x15, &[5]));
                    return Ok(());
                }
                self.offset = 0;
                self.object = if command == 4 {
                    let mut book = vec![0; 64];
                    for (index, entry) in book.chunks_exact_mut(32).enumerate() {
                        entry[16..18].copy_from_slice(&((index + 1) as u16).to_le_bytes());
                        entry[20..24].fill((index + 1) as u8);
                    }
                    book
                } else {
                    assert_eq!(
                        CRC_8_SMBUS.checksum(&frame[1..frame.len() - 1]),
                        *frame.last().unwrap()
                    );
                    log(self.model)
                };
                self.pending.push_back(response(
                    command,
                    6,
                    &(self.object.len() as u32).to_le_bytes(),
                ));
            }
            8 | 9 => {
                self.block = command;
                self.send_block();
            }
            6 => {
                self.offset = (self.offset + 200).min(self.object.len());
                if self.offset < self.object.len() {
                    self.send_block();
                }
            }
            0x15 => {
                self.naks += 1;
                self.send_block();
            }
            7 => {
                assert_eq!(
                    CRC_8_SMBUS.checksum(&frame[1..frame.len() - 1]),
                    *frame.last().unwrap()
                );
                self.pending.push_back(response(7, 6, &[]));
            }
            _ => panic!("unexpected Symbios command"),
        }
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
fn both_models_stream_retry_fingerprint_cancel_and_clock() {
    for model in [1, 7] {
        run(async {
            let mut session = Symbios::connect(Device::new(model), Timer, 4096)
                .await
                .unwrap();
            assert_eq!(session.identify().await.unwrap().model, model);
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
            assert_eq!(dives.len(), 2);
            assert_eq!(dives[0].fingerprint(), [2; 4]);
            assert_eq!(dives[0].data(), log(model));
            let mut count = 0;
            session
                .download(
                    Some(dives[1].fingerprint()),
                    || false,
                    |_| {
                        count += 1;
                        ControlFlow::Continue(())
                    },
                )
                .await
                .unwrap();
            assert_eq!(count, 1);
            assert_eq!(
                session
                    .download(None, || true, |_| panic!("cancelled"))
                    .await
                    .unwrap(),
                DownloadOutcome::Cancelled
            );
            session
                .set_time(jiff::civil::DateTime::new(2024, 3, 15, 10, 20, 30, 0).unwrap())
                .await
                .unwrap();
            assert_eq!(session.close().naks, 1);
        });
    }
}
#[test]
fn missing_logbook_is_an_empty_success() {
    run(async {
        let mut device = Device::new(7);
        device.empty = true;
        let mut session = Symbios::connect(device, Timer, 1024).await.unwrap();
        session.identify().await.unwrap();
        assert_eq!(
            session
                .download(None, || false, |_| panic!("empty callback"))
                .await
                .unwrap(),
            DownloadOutcome::Complete
        );
    });
}
#[test]
fn parser_gases_time_tanks_sensor_values_and_old_variant() {
    let data = log(7);
    let dive = parse(&data).unwrap();
    assert_eq!(dive.start.unwrap().year(), 2021);
    assert_eq!(dive.start.unwrap().hour(), 2);
    assert_eq!(dive.utc_offset, Some(7200));
    assert_eq!(dive.duration, Some(Duration::from_secs(20)));
    assert_eq!(dive.samples.len(), 2);
    assert_eq!(dive.samples[0].time, Duration::from_secs(10));
    assert_eq!(dive.samples[1].time, Duration::from_secs(20));
    assert_eq!(dive.max_depth.unwrap().metres(), 20.0);
    assert_eq!(dive.gas_mixes[0].oxygen.percent(), 32.0);
    assert_eq!(dive.tanks.len(), 3);
    assert_eq!(dive.samples[0].ppo2_sensors[0].unwrap().bar(), 1.3);
    assert_eq!(dive.location.unwrap().latitude, 2.0);
    let mut old = record(1, 64);
    old[2] = 1;
    old[10] = 5;
    old.extend([15, 4, 1, 8]);
    old.extend([21, 6, 0, 0, 0, 0]);
    let dive = parse(&old).unwrap();
    assert_eq!(dive.utc_offset, None);
    let mut malformed = old;
    malformed[67] = 12;
    assert!(parse(&malformed).is_err());
}
#[test]
fn codec_vectors_and_malformed_records() {
    assert_eq!(
        encode_request(7, &[24, 3, 15, 10, 20, 30]).unwrap(),
        [7, 24, 3, 15, 10, 20, 30, 0x7b]
    );
    assert_eq!(decode_response(&[0x87, 6, 0x12], 7).unwrap(), []);
    assert!(matches!(
        decode_response(&[0x84, 0x15, 5, 0x0d], 4),
        Err(Error::Rejected { code: 5, .. })
    ));
    let mut malformed = response(1, 6, &[0; 20]);
    malformed[2] ^= 1;
    assert!(decode_response(&malformed, 1).is_err());
    let data = log(7);
    for size in 0..64 {
        assert!(parse(&data[..size]).is_err());
    }
    let mut malformed = data.clone();
    malformed[65] = 1;
    assert!(parse(&malformed).is_err());
    let mut malformed = data;
    malformed[10] = 0;
    assert!(parse(&malformed).is_err());
}

#[test]
fn recorded_ceilings_remain_distinct_from_unknown_next_stops() {
    use divecomputer_core::{
        dive::{Deco, EventKind},
        units::Depth,
    };
    for value in [0u8, 3] {
        let mut data = log(7);
        let mut offset = 0;
        while offset < data.len() {
            if data[offset] == 10 {
                data[offset + 3] = value;
                break;
            }
            offset += usize::from(data[offset + 1]);
        }
        let dive = parse(&data).unwrap();
        assert_eq!(
            dive.samples[0].ceiling,
            Some(Depth::from_metres(f64::from(value)))
        );
        assert_eq!(dive.samples[1].ceiling, None);
        if value == 0 {
            assert_eq!(
                dive.samples[0].deco,
                Some(Deco::Ndl {
                    time: Duration::from_secs(1200)
                })
            );
        } else {
            assert_eq!(dive.samples[0].deco, None);
            assert!(
                dive.events
                    .iter()
                    .any(|e| e.kind == EventKind::Vendor { code: 10, value: 3 })
            );
        }
    }
}
