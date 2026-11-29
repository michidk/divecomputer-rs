//! Synthetic Black mounted-file store and tagged records, not hardware captures.
#![cfg(feature = "xdeep-black")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{
    Error, Result,
    transport::storage::{DirectoryEntry, EntryKind, FileStore},
};
use divecomputer_protocol::xdeep_black::{Timing, download, parse};
use std::{
    collections::BTreeMap,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
};
fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return v;
        }
    }
}
fn summary(time: u32) -> Vec<u8> {
    let mut data = vec![0; 25];
    data[..4].copy_from_slice(&time.to_le_bytes());
    data[8..10].copy_from_slice(&234u16.to_le_bytes());
    data[0x10..0x12].copy_from_slice(&100u16.to_le_bytes());
    data[0x12..0x14].copy_from_slice(&1185u16.to_le_bytes());
    data[0x18] = 32;
    data
}
fn profile() -> Vec<u8> {
    vec![
        6, 0, 0xb0, 7, 6, 0, 0x11, 0x4a, 6, 0, 0xe2, 0x10, 11, 0, 0x80, 0x0c,
    ]
}
struct Store {
    files: BTreeMap<String, Vec<u8>>,
    reads: Vec<String>,
}
impl FileStore for Store {
    async fn list(&mut self, path: &str) -> Result<Vec<DirectoryEntry>> {
        let entries = match path {
            "" => vec![("lbdata", EntryKind::Directory)],
            "lbdata" => vec![("a", EntryKind::Directory), ("b", EntryKind::Directory)],
            _ => vec![
                ("summary.bin", EntryKind::File),
                ("logbook.bin", EntryKind::File),
            ],
        };
        Ok(entries
            .into_iter()
            .map(|(name, kind)| DirectoryEntry::new(name.into(), kind))
            .collect())
    }
    async fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>> {
        self.reads.push(path.into());
        let data = self.files.get(path).ok_or(Error::Disconnected)?;
        if data.len() > limit {
            return Err(Error::Unsupported("test size limit"));
        }
        Ok(data.clone())
    }
}
fn store() -> Store {
    Store {
        files: BTreeMap::from([
            ("lbdata/a/summary.bin".into(), summary(100)),
            ("lbdata/b/summary.bin".into(), summary(200)),
            ("lbdata/a/logbook.bin".into(), profile()),
            ("lbdata/b/logbook.bin".into(), profile()),
        ]),
        reads: vec![],
    }
}
#[test]
fn same_tick_temperature_and_explicit_timing() -> Result<()> {
    let dive = parse(&summary(100), &profile(), Timing::TickSeconds)?;
    assert_eq!(dive.samples.len(), 2);
    assert_eq!(dive.samples[0].time, std::time::Duration::from_secs(6));
    assert!(
        (dive.samples[0]
            .temperature
            .ok_or(Error::Disconnected)?
            .celsius()
            - 18.5)
            .abs()
            < 1e-9
    );
    assert_eq!(dive.events.len(), 1);
    let legacy = parse(&summary(100), &profile(), Timing::LegacyFiveSeconds)?;
    assert_eq!(legacy.samples[0].time, std::time::Duration::from_secs(5));
    assert!(parse(&summary(100), &profile()[..15], Timing::TickSeconds).is_err());
    let mut backwards = profile();
    backwards[12] = 5;
    assert!(parse(&summary(100), &backwards, Timing::TickSeconds).is_err());
    Ok(())
}
#[test]
fn unordered_directory_download_and_callback_stop() -> Result<()> {
    run(async {
        let mut source = store();
        let mut records = vec![];
        download(&mut source, None, 1024, 10, |raw| {
            records.push(raw);
            ControlFlow::Break(())
        })
        .await?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].fingerprint()?, 200u32.to_le_bytes());
        assert!(!source.reads.iter().any(|p| p == "lbdata/a/logbook.bin"));
        let mut source = store();
        let mut records = vec![];
        download(&mut source, Some(150u32.to_le_bytes()), 1024, 10, |raw| {
            records.push(raw);
            ControlFlow::Continue(())
        })
        .await?;
        assert_eq!(records.len(), 1);
        Ok(())
    })
}
