//! Synthetic specification replays; no physical-device capture.
#![cfg(feature = "deepsix-excursion")]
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
    transport::{Clock, PacketLink},
};
use divecomputer_protocol::deepsix_excursion::{
    DownloadOutcome, Excursion, decode_frame, encode_frame, parse,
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
fn legacy() -> Vec<u8> {
    let mut data = vec![0; 156];
    data[4] = 0;
    data[12..18].copy_from_slice(&[24, 6, 12, 14, 30, 0]);
    data[0x12] = 12;
    data[0x18..0x1c].copy_from_slice(&10u32.to_le_bytes());
    data[0x1c..0x1e].copy_from_slice(&2000u16.to_le_bytes());
    data[0x30..0x36].copy_from_slice(b"D01-5B");
    data[0x38..0x3c].copy_from_slice(&1000u32.to_le_bytes());
    let profile = [2, 0, 0xd0, 7, 200, 0, 5, 0, 0, 0, 25, 0];
    data[8..12].copy_from_slice(&(profile.len() as u32).to_le_bytes());
    data.extend(profile);
    data
}
fn modern() -> Vec<u8> {
    let mut data = vec![0; 129];
    data[2] = 129;
    data[3] = 1;
    data[5] = 10;
    data[12..18].copy_from_slice(&[24, 6, 12, 14, 30, 0]);
    data[0x12] = 4;
    data[0x23..0x29].copy_from_slice(b"D01-6A");
    data[0x2d..0x2f].copy_from_slice(&1000u16.to_le_bytes());
    data[127] = 30;
    data[128] = 85;
    let mut profile = vec![4, 0, 2, 1, 1, 7, 1, 2, 2, 1, 6, 1, 1, 2, 7, 3, 10, 6];
    profile.extend([0xd0, 7, 11, 0x80, 4, 1, 32, 0, 2, 0, 30, 0, 0, 0]);
    profile.extend([200, 0, 0, 60, 0, 0, 0, 0, 0, 0xc4, 9, 0xaa]);
    data[8..12].copy_from_slice(&(profile.len() as u32).to_le_bytes());
    data.extend(profile);
    data
}
struct Device {
    modern: bool,
    pending: VecDeque<Vec<u8>>,
    numbers: Vec<u16>,
}
impl PacketLink for Device {
    fn max_packet_len(&self) -> usize {
        260
    }
    async fn send(&mut self, frame: &[u8]) -> Result<()> {
        let group = frame[0];
        let command = frame[1];
        let direction = frame[2];
        let payload = &frame[4..frame.len() - 1];
        assert_eq!(
            encode_frame(group, command, direction, payload).unwrap(),
            frame
        );
        let data = match (group, command) {
            (0xb0, 0x28 | 0x27) => vec![],
            (0xa0, 1) => vec![0; 6],
            (0xa0, 2) => {
                if self.modern {
                    b"D01-6A".to_vec()
                } else {
                    b"D01-5B".to_vec()
                }
            }
            (0xa0, 3) => b"ABC123456789".to_vec(),
            (0xa0, 4) | (0xc0, 5) => 2u16.to_le_bytes().to_vec(),
            (0xc0, 6) => vec![9, 0, 0, 0],
            (0xc0, 8) => 3u32.to_le_bytes().to_vec(),
            (0xc0, 2) => {
                let number = u16::from_le_bytes(payload.try_into().unwrap());
                self.numbers.push(number);
                let mut header = if self.modern {
                    modern()[..129].to_vec()
                } else {
                    legacy()[..156].to_vec()
                };
                header[8..12].copy_from_slice(&4u32.to_le_bytes());
                header[17] = number as u8;
                header
            }
            (0xc0, 3) => vec![1, 2, 3, 4, 0xff, 0xff],
            (0xb0, 1 | 3) => payload.to_vec(),
            _ => panic!("unexpected Deep Six command"),
        };
        self.pending
            .push_back(encode_frame(group + 1, command, direction, &data).unwrap());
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
fn both_index_schemes_chunk_padding_fingerprint_and_cancel() {
    for modern in [false, true] {
        run(async {
            let device = Device {
                modern,
                pending: VecDeque::new(),
                numbers: vec![],
            };
            let mut session = Excursion::connect(device, Timer, 1024).await.unwrap();
            let identity = session.identify().await.unwrap();
            assert_eq!(&identity.serial[3..], b"123456789");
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
            assert_eq!(&dives[0].data()[dives[0].data().len() - 4..], &[1, 2, 3, 4]);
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
                .set_time(jiff::civil::DateTime::new(2024, 6, 12, 14, 30, 0, 0).unwrap())
                .await
                .unwrap();
            let link = session.close();
            assert_eq!(&link.numbers[..2], if modern { &[9, 3] } else { &[2, 1] });
        });
    }
}
#[test]
fn layouts_decode_pressure_timing_cns_gas_and_missed_samples() {
    let dive = parse(&legacy()).unwrap();
    assert_eq!(dive.utc_offset, Some(0));
    assert_eq!(dive.samples[0].time, Duration::from_secs(10));
    assert_eq!(dive.samples[0].temperature.unwrap().celsius(), 20.0);
    assert_eq!(dive.samples[0].cns, Some(25.0));
    let dive = parse(&modern()).unwrap();
    assert_eq!(dive.utc_offset, Some(3600));
    assert_eq!(dive.samples[0].time, Duration::from_secs(30));
    assert_eq!(dive.gas_mixes[0].oxygen.percent(), 32.0);
    assert_eq!(dive.samples[0].cns, Some(25.0));
}
#[test]
fn malformed_frames_profiles_descriptors_and_legacy_tags_fail() {
    assert_eq!(
        encode_frame(0xb0, 0x28, 0, &[]).unwrap(),
        [0xb0, 0x28, 0, 0, 0x27]
    );
    let mut response = encode_frame(0xa1, 1, 1, &[0; 6]).unwrap();
    assert!(decode_frame(&response, 0xa0, 1, 1).is_ok());
    response[4] ^= 1;
    assert!(decode_frame(&response, 0xa0, 1, 1).is_err());
    let data = modern();
    for length in 0..data.len() {
        assert!(parse(&data[..length]).is_err());
    }
    let mut bad = modern();
    bad[130] = 0;
    bad[131] = 7;
    assert!(parse(&bad).is_err());
    let mut bad = legacy();
    bad[156] = 99;
    assert!(parse(&bad).is_err());
}

#[test]
fn old_firmware_extended_samples_and_invalid_cold_temperature() {
    let mut bytes = legacy();
    bytes.truncate(156);
    bytes[0x30..0x36].copy_from_slice(b"D01-4C");
    let profile = [2, 0, 0xd0, 7, 0x15, 5, 0, 0, 2, 0, 0xd0, 7, 9, 0];
    bytes[8..12].copy_from_slice(&(profile.len() as u32).to_le_bytes());
    bytes.extend(profile);
    let dive = parse(&bytes).unwrap();
    assert_eq!(dive.samples.len(), 2);
    assert_eq!(dive.samples[1].time, Duration::from_secs(20));
    assert!(dive.samples[1].temperature.is_none());
    assert_eq!(dive.utc_offset, None);
}
