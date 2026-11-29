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
        for mismatch in [false, true] {
            let raw = record();
            let mut connected = vec![0; 36];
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
