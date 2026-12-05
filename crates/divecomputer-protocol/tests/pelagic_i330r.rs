//! Synthetic i330R/DSX BLE sessions from the published wire facts; no hardware claim.
#![cfg(feature = "pelagic-i330r")]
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
    checksum::CRC_16_IBM_3740,
    dive::DiveMode,
    transport::{Clock, PacketLink},
};
use divecomputer_protocol::pelagic_i330r::{
    DownloadOutcome, I330r, Model, decode_packet, encode_packet, parse,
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
        Poll::Pending => panic!("blocked synthetic replay"),
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
fn crc_record(mut data: Vec<u8>) -> Vec<u8> {
    let crc = CRC_16_IBM_3740.checksum(&data[..254]);
    data[254..].copy_from_slice(&crc.to_be_bytes());
    data
}
struct Device {
    pairing_stage: std::rc::Rc<std::cell::Cell<u8>>,
    model: Model,
    pending: VecDeque<Vec<u8>>,
    flash_reads: usize,
    corrupt_once: bool,
    reject: bool,
}
impl Device {
    fn new(model: Model) -> Self {
        Self {
            pairing_stage: std::rc::Rc::new(std::cell::Cell::new(0)),
            model,
            pending: VecDeque::new(),
            flash_reads: 0,
            corrupt_once: false,
            reject: false,
        }
    }
    fn response(&mut self, command: u8, data: &[u8], status: u8) {
        for chunk in data.chunks(96) {
            self.pending
                .push_back(encode_packet(0, command, chunk).unwrap());
        }
        self.pending
            .push_back(encode_packet(0xc0, command, &[status, 0]).unwrap());
    }
    fn bounds(&self) -> (u32, u32, u32, u32, u32) {
        if self.model == Model::Dsx {
            (0x0080_0000, 0x0088_0000, 512, 0x0100_0000, 0x0200_0000)
        } else {
            (0x0010_2000, 0x0010_6000, 64, 0x0010_a000, 0x0040_0000)
        }
    }
}
impl PacketLink for Device {
    fn max_packet_len(&self) -> usize {
        260
    }
    async fn send(&mut self, frame: &[u8]) -> Result<()> {
        let command = frame[2];
        let packet = decode_packet(frame, command).unwrap();
        let (begin, end, entry, profile, flash_end) = self.bounds();
        if command == 0xfa {
            self.pairing_stage
                .set(if packet.flags == 0x40 { 1 } else { 2 });
        } else if command == 0xfb {
            self.pairing_stage.set(3);
        }
        match command {
            0xfa => self.response(
                command,
                &[],
                if packet.flags == 0x40 {
                    1
                } else if self.reject {
                    13
                } else {
                    2
                },
            ),
            0xfb => self.response(
                command,
                if packet.flags == 0x80 { &[7; 16] } else { &[] },
                if packet.flags == 0x40 { 1 } else { 2 },
            ),
            0x21 => {
                let mut identity = [0; 16];
                identity[12..14].copy_from_slice(&self.model.code().to_be_bytes());
                self.response(command, &identity, 2);
            }
            0x97 => {
                assert_eq!(
                    &packet.payload[..4],
                    if self.model == Model::Dsx {
                        &[255; 4]
                    } else {
                        b"701U"
                    }
                );
                self.response(command, &[], 1);
            }
            0x27 => {
                let mut record = vec![0; 256];
                record[12..15].copy_from_slice(&[0x56, 0x34, 0x12]);
                self.response(command, &crc_record(record), 2);
            }
            0x2f => {
                let mut map = vec![0; 256];
                for (offset, value) in [
                    (0x50, begin),
                    (0x54, end - 1),
                    (0x58, begin),
                    (
                        0x5c,
                        if self.model == Model::Dsx {
                            begin + entry
                        } else {
                            begin + entry - 1
                        },
                    ),
                    (0x70, profile),
                    (0x74, flash_end - 1),
                    (0x78, profile),
                    (0x7c, profile + 512),
                ] {
                    map[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                }
                self.response(command, &crc_record(map), 2);
            }
            0x0d => {
                self.flash_reads += 1;
                let address = u32::from_le_bytes(packet.payload[..4].try_into().unwrap());
                let size = u32::from_le_bytes(packet.payload[4..8].try_into().unwrap()) as usize;
                let mut data = vec![0x31; size];
                if address == begin {
                    assert_eq!(size, entry as usize);
                    data[8..12].copy_from_slice(&profile.to_le_bytes());
                    data[12..16].copy_from_slice(
                        &(profile + if self.model == Model::Dsx { 320 } else { 128 }).to_le_bytes(),
                    );
                } else {
                    assert_eq!(address, profile);
                }
                self.response(command, &data, 2);
                if self.corrupt_once {
                    self.corrupt_once = false;
                    self.pending.front_mut().unwrap()[3] ^= 1;
                }
            }
            _ => panic!("unexpected i330R command"),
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
fn pairing_authorization_identity_download_fingerprint_retry_and_cleanup() {
    for model in [Model::I330r, Model::Dsx] {
        run(async {
            let mut device = Device::new(model);
            device.corrupt_once = true;
            let mut session = I330r::connect(device, Timer).await.unwrap();
            let code = session.pair(&[1, 2, 3, 4, 5, 6]).await.unwrap();
            assert_eq!(code, [7; 16]);
            session.authorize(&code).await.unwrap();
            let identity = session.identify().await.unwrap();
            assert_eq!(identity.model, model);
            assert_eq!(identity.serial, 123_456);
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
            assert_eq!(dives.len(), 1);
            assert_eq!(
                dives[0].fingerprint().len(),
                if model == Model::Dsx { 512 } else { 64 }
            );
            assert_eq!(
                dives[0].data().len(),
                if model == Model::Dsx { 832 } else { 192 }
            );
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
                    .download(None, || true, |_| panic!("cancelled callback"))
                    .await
                    .unwrap(),
                DownloadOutcome::Cancelled
            );
            let link = session.close();
            assert!(link.flash_reads >= 4);
        });
    }
}
#[test]
fn invalid_access_code_and_pin_are_explicit_errors() {
    run(async {
        let mut device = Device::new(Model::I330r);
        device.reject = true;
        let mut session = I330r::connect(device, Timer).await.unwrap();
        assert!(session.authorize(&[0; 16]).await.is_err());
        assert!(session.pair(&[1, 2, 3, 4, 5, 10]).await.is_err());
        assert!(matches!(
            session.authorize(&[7; 16]).await,
            Err(Error::Rejected {
                command: 0xfa,
                code: 13
            })
        ));
        assert!(session.identify().await.is_err());
    });
}
#[test]
fn packet_codec_matches_spec_and_checks_crc_echo_length() {
    let frame = encode_packet(0x40, 0xfa, &[0; 9]).unwrap();
    assert_eq!(
        frame,
        [0xcd, 0x40, 0xfa, 0xf6, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(decode_packet(&frame, 0xfa).unwrap().payload, &[0; 9]);
    assert!(decode_packet(&frame, 0xfb).is_err());
    for len in 0..frame.len() {
        assert!(decode_packet(&frame[..len], 0xfa).is_err());
    }
    for offset in 0..frame.len() {
        let mut malformed = frame.clone();
        malformed[offset] ^= 1;
        assert!(decode_packet(&malformed, 0xfa).is_err());
    }
    assert!(encode_packet(0, 0, &[0; 256]).is_err());
}
fn record(model: Model) -> Vec<u8> {
    let dsx = model == Model::Dsx;
    let (entry, header, footer, sample) = if dsx {
        (512, 768, 64, 32)
    } else {
        (64, 144, 48, 16)
    };
    let mut data = vec![0; header + sample + footer];
    data[3] = 14;
    data[4] = 30;
    data[5] = 12;
    data[6] = 6;
    data[7] = 24;
    if dsx {
        data[45] = 1;
        data[entry + 0x70] = 30;
        data[entry + 0x71] = 85;
        data[header] = 0x10;
        data[header + 12..header + 14].copy_from_slice(&130u16.to_le_bytes());
        data[header + 14..header + 16].copy_from_slice(&2000u16.to_le_bytes());
        data[header + 16] = 17;
        data[header + 19] = 4;
    } else {
        data[header + 9] = 130;
    }
    data[entry + 0x24] = 10;
    data[header + 2..header + 4].copy_from_slice(&1000u16.to_le_bytes());
    data[header + 4..header + 6].copy_from_slice(&20u16.to_le_bytes());
    data[header + 10..header + 12].copy_from_slice(&680u16.to_le_bytes());
    let footer = header + sample;
    data[footer + 8..footer + 10].copy_from_slice(&10u16.to_le_bytes());
    data[footer + 10..footer + 12].copy_from_slice(&1000u16.to_le_bytes());
    data
}
#[test]
fn parser_decodes_both_models_and_rejects_malformed_records() {
    for model in [Model::I330r, Model::Dsx] {
        let data = record(model);
        let dive = parse(&data, model).unwrap();
        assert_eq!(dive.start.unwrap().year(), 2024);
        assert_eq!(dive.samples.len(), 1);
        assert_eq!(dive.samples[0].time, Duration::from_secs(10));
        assert!((dive.samples[0].depth.unwrap().metres() - 30.48).abs() < 1e-9);
        assert!((dive.samples[0].temperature.unwrap().celsius() - 20.0).abs() < 1e-9);
        assert_eq!(dive.samples[0].ppo2.unwrap().bar(), 1.3);
        if model == Model::Dsx {
            assert_eq!(dive.samples[0].pressures.len(), 1);
            assert_eq!(dive.events.len(), 1);
        }
        assert!(parse(&data[..data.len() - 1], model).is_err());
        let mut malformed = data.clone();
        malformed[6] = 13;
        assert!(parse(&malformed, model).is_err());
        let mut malformed = data.clone();
        malformed[if model == Model::Dsx { 512 } else { 64 } + 0x24] = 0;
        assert!(parse(&malformed, model).is_err());
    }
}

#[test]
fn dsx_mode_two_retains_sidemount_scuba_samples() {
    let mut data = record(Model::Dsx);
    data[45] = 2;
    let dive = parse(&data, Model::Dsx).unwrap();
    assert_eq!(dive.mode, Some(DiveMode::OpenCircuit));
    assert_eq!(dive.gas_mixes.len(), 6);
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(dive.samples[0].time, Duration::from_secs(10));
    assert!((dive.samples[0].depth.unwrap().metres() - 30.48).abs() < 1e-9);
    assert!(dive.samples[0].temperature.is_some());
}

fn freedive_record(samples: &[[u8; 4]]) -> Vec<u8> {
    let scuba = record(Model::I330r);
    let mut data = scuba[..144].to_vec();
    data[2] = 2;
    data[64 + 0x10..64 + 0x13].fill(255);
    for sample in samples {
        data.extend_from_slice(sample);
    }
    let footer = data.len();
    data.extend_from_slice(&scuba[160..]);
    data[footer + 12..footer + 14].copy_from_slice(&500u16.to_le_bytes());
    data
}

#[test]
fn freedive_depth_and_time_include_surface_and_final_four_byte_sample() {
    let samples = [
        [0xe8, 0x03, 0xaa, 0xbb],
        [255; 4],
        [0; 4],
        [0xf0, 0, 255, 255],
        [100, 0, 0, 0],
    ];
    for model in [Model::I330r, Model::I330rConsole] {
        for interval in [0, 10, 255] {
            let mut data = freedive_record(&samples);
            data[64 + 0x24] = interval;
            let dive = parse(&data, model).unwrap();
            assert_eq!(dive.mode, Some(DiveMode::Freedive));
            assert_eq!(dive.start.unwrap().year(), 2024);
            assert_eq!(dive.duration, Some(Duration::from_secs(4)));
            assert_eq!(dive.samples.len(), 4);
            assert_eq!(dive.gas_mixes, [] as [divecomputer_core::dive::GasMix; 0]);
            assert_eq!(dive.tanks, [] as [divecomputer_core::dive::Tank; 0]);
            assert_eq!(dive.events, [] as [divecomputer_core::dive::Event; 0]);
            assert!(dive.min_temperature.is_none());
            assert!(dive.max_temperature.is_none());
            assert!((dive.max_depth.unwrap().metres() - 30.48).abs() < 1e-9);
            assert!((dive.avg_depth.unwrap().metres() - 15.24).abs() < 1e-9);
            for (index, (sample, metres)) in dive
                .samples
                .iter()
                .zip([30.48, 0.0, 7.3152, 3.048])
                .enumerate()
            {
                assert_eq!(sample.time, Duration::from_secs(index as u64 + 1));
                assert!((sample.depth.unwrap().metres() - metres).abs() < 1e-9);
                assert!(sample.temperature.is_none());
                assert_eq!(
                    sample.pressures,
                    [] as [divecomputer_core::dive::TankPressure; 0]
                );
                assert!(sample.deco.is_none());
                assert!(sample.ppo2.is_none());
                assert!(sample.cns.is_none());
                assert!(sample.time_to_surface.is_none());
            }
        }
    }
}

#[test]
fn freedive_zero_samples_advance_time_and_erased_samples_do_not() {
    let surface = parse(&freedive_record(&[[0; 4]]), Model::I330r).unwrap();
    assert_eq!(surface.duration, Some(Duration::from_secs(1)));
    assert_eq!(surface.samples.len(), 1);
    assert_eq!(surface.samples[0].depth.unwrap().metres(), 0.0);
    for samples in [&[][..], &[[255; 4]][..]] {
        let empty = parse(&freedive_record(samples), Model::I330r).unwrap();
        assert_eq!(empty.duration, Some(Duration::ZERO));
        assert_eq!(empty.samples, [] as [divecomputer_core::dive::Sample; 0]);
    }
}

#[test]
fn freedive_rejects_truncation_and_partial_samples() {
    for model in [Model::I330r, Model::I330rConsole] {
        let data = freedive_record(&[[100, 0, 0, 0]]);
        for length in 0..192 {
            assert!(parse(&data[..length], model).is_err());
        }
        for removed in 1..=3 {
            assert!(parse(&data[..data.len() - removed], model).is_err());
            let mut misaligned = data.clone();
            misaligned.splice(144..144, vec![0; removed]);
            assert!(parse(&misaligned, model).is_err());
        }
    }
}

#[test]
fn asynchronous_pairing_callback_can_cancel_without_submitting_pin() {
    run(async {
        let device = Device::new(Model::I330r);
        let stage = std::rc::Rc::clone(&device.pairing_stage);
        let mut session = I330r::connect(device, Timer).await.unwrap();
        let mut requested = false;
        let result = session
            .pair_with(|| {
                requested = true;
                assert_eq!(stage.get(), 2);
                core::future::ready(Err(Error::Unsupported("PIN entry cancelled")))
            })
            .await;
        assert!(requested);
        assert!(matches!(
            result,
            Err(Error::Unsupported("PIN entry cancelled"))
        ));
        let code = session
            .pair_with(|| core::future::ready(Ok([0, 1, 2, 3, 4, 5])))
            .await
            .unwrap();
        assert_eq!(code, [7; 16]);
        assert!(
            session
                .pair_with(|| core::future::ready(Ok([10; 6])))
                .await
                .is_err()
        );
        let mut called = false;
        assert!(
            session
                .pair_with(|| {
                    called = true;
                    core::future::ready(Ok([0; 6]))
                })
                .await
                .is_err()
        );
        assert!(!called);
    });
}
