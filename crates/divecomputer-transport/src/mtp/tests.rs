//! Synthetic standard PTP transactions; no hardware captures.
use super::*;
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use divecomputer_core::transport::Clock;
use std::collections::VecDeque;
#[derive(Default)]
struct Link {
    input: VecDeque<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    wait: bool,
}
impl Link {
    fn transaction(&mut self, id: u32, code: u16, data: Option<Vec<u8>>) {
        let mut bytes = Vec::new();
        if let Some(data) = data {
            bytes.extend(container(id, 2, code, &data));
        }
        bytes.extend(container(id, 3, 0x2001, &[]));
        self.input.extend(bytes.chunks(64).map(<[u8]>::to_vec));
    }
}
impl BulkTransfer for Link {
    async fn read_bulk(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        let data = self.input.pop_front().ok_or(Error::Timeout)?;
        buffer
            .get_mut(..data.len())
            .ok_or_else(invalid)?
            .copy_from_slice(&data);
        Ok(data.len())
    }
}
impl BulkWrite for Link {
    fn write_bulk(&mut self, data: &[u8], _: Duration) -> impl Future<Output = Result<()>> {
        self.writes.push(data.to_vec());
        core::future::ready(Ok(()))
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
impl MonotonicClock for Timer {
    fn now(&self) -> Result<Duration> {
        Ok(Duration::ZERO)
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("synthetic replay blocked"),
    }
}
fn container(id: u32, kind: u16, code: u16, data: &[u8]) -> Vec<u8> {
    let mut bytes = u32::try_from(data.len().saturating_add(12))
        .unwrap_or_default()
        .to_le_bytes()
        .to_vec();
    bytes.extend(kind.to_le_bytes());
    bytes.extend(code.to_le_bytes());
    bytes.extend(id.to_le_bytes());
    bytes.extend(data);
    bytes
}
fn ids(items: &[u32]) -> Vec<u8> {
    let mut data = u32::try_from(items.len())
        .unwrap_or_default()
        .to_le_bytes()
        .to_vec();
    for id in items {
        data.extend(id.to_le_bytes());
    }
    data
}
fn info(name: &str, parent: u32, kind: EntryKind, size: u32) -> Vec<u8> {
    let mut data = vec![0; 52];
    if let Some(p) = data.get_mut(..4) {
        p.copy_from_slice(&7u32.to_le_bytes());
    }
    let format: u16 = if kind == EntryKind::Directory {
        0x3001
    } else {
        0x3000
    };
    if let Some(p) = data.get_mut(4..6) {
        p.copy_from_slice(&format.to_le_bytes());
    }
    if let Some(p) = data.get_mut(8..12) {
        p.copy_from_slice(&size.to_le_bytes());
    }
    if let Some(p) = data.get_mut(38..42) {
        p.copy_from_slice(&parent.to_le_bytes());
    }
    if let (EntryKind::Directory, Some(p)) = (kind, data.get_mut(42)) {
        *p = 1;
    }
    data.push(u8::try_from(name.encode_utf16().count().saturating_add(1)).unwrap_or_default());
    for unit in name.encode_utf16() {
        data.extend(unit.to_le_bytes());
    }
    data.extend([0, 0, 0, 0, 0]);
    data
}
fn opened() -> Result<Mtp<Link, Timer>> {
    let mut link = Link::default();
    link.transaction(0, 0x1002, None);
    link.transaction(1, 0x1004, Some(ids(&[7])));
    run(Mtp::open(link, Timer, 64, 1, None, 16))
}
#[test]
fn garmin_directory_walk_and_file_read_use_selected_storage_and_context() -> Result<()> {
    let mut store = opened()?;
    store.link.transaction(2, 0x1007, Some(ids(&[10])));
    store
        .link
        .transaction(3, 0x1008, Some(info("Garmin", 0, EntryKind::Directory, 0)));
    store.link.transaction(4, 0x1007, Some(ids(&[11])));
    store.link.transaction(
        5,
        0x1008,
        Some(info("Activity", 10, EntryKind::Directory, 0)),
    );
    store.link.transaction(6, 0x1007, Some(ids(&[12])));
    store
        .link
        .transaction(7, 0x1008, Some(info("dive.fit", 11, EntryKind::File, 3)));
    store.link.transaction(8, 0x1009, Some(vec![8, 9, 10]));
    store.link.transaction(9, 0x1003, None);
    assert_eq!(store.storage_id(), 7);
    assert_eq!(run(store.read("garmin/ACTIVITY/dive.fit", 3))?, [8, 9, 10]);
    assert_eq!(
        store.link.writes.get(2),
        Some(&container(
            2,
            1,
            0x1007,
            &[7u32.to_le_bytes(), 0u32.to_le_bytes(), ROOT.to_le_bytes()].concat()
        ))
    );
    run(store.close())?;
    assert!(run(store.close()).is_err());
    assert_eq!(store.into_inner().writes.len(), 10);
    Ok(())
}
#[test]
fn container_fragments_and_coalesced_response_survive_every_split() -> Result<()> {
    let stream = [
        container(2, 2, 0x1007, &ids(&[])),
        container(2, 3, 0x2001, &[]),
    ]
    .concat();
    for split in 1..stream.len() {
        let mut store = opened()?;
        store
            .link
            .input
            .push_back(stream.get(..split).ok_or_else(invalid)?.to_vec());
        store
            .link
            .input
            .push_back(stream.get(split..).ok_or_else(invalid)?.to_vec());
        assert_eq!(run(store.list(""))?.len(), 0);
    }
    let mut store = opened()?;
    store
        .link
        .input
        .extend(stream.chunks(1).map(<[u8]>::to_vec));
    assert_eq!(run(store.list(""))?.len(), 0);
    Ok(())
}
#[test]
fn malformed_container_ids_lengths_responses_and_extra_bytes_poison_session() -> Result<()> {
    let bad = [
        container(3, 2, 0x1007, &ids(&[])),
        container(2, 2, 0x1008, &ids(&[])),
        container(2, 3, 0x2002, &[]),
        container(2, 2, 0x1007, &[0; 100]),
        [
            container(2, 2, 0x1007, &ids(&[])),
            container(2, 3, 0x2001, &[]),
            vec![1],
        ]
        .concat(),
        vec![0; 12],
    ];
    for data in bad {
        let mut store = opened()?;
        store.link.input.extend(data.chunks(64).map(<[u8]>::to_vec));
        assert!(run(store.list("")).is_err());
        let writes = store.link.writes.len();
        assert!(run(store.list("")).is_err());
        assert_eq!(store.link.writes.len(), writes);
    }
    Ok(())
}
#[test]
fn metadata_checks_parent_storage_names_utf16_and_truncation() -> Result<()> {
    let data = info("dívé.fit", 10, EntryKind::File, 3);
    assert_eq!(ObjectInfo::decode(&data)?.name, "dívé.fit");
    for end in 0..data.len() {
        assert!(ObjectInfo::decode(data.get(..end).ok_or_else(invalid)?).is_err());
    }
    for name in ["..", "a/b", "a\\b", "C:x", "nul\0x"] {
        assert!(ObjectInfo::decode(&info(name, 0, EntryKind::File, 0)).is_err());
    }
    let mut invalid_utf16 = data.clone();
    invalid_utf16
        .get_mut(53..55)
        .ok_or_else(invalid)?
        .copy_from_slice(&0xd800u16.to_le_bytes());
    assert!(ObjectInfo::decode(&invalid_utf16).is_err());
    for (offset, bytes) in [(0usize, 8u32.to_le_bytes()), (38, 1u32.to_le_bytes())] {
        let mut store = opened()?;
        let mut metadata = info("dive.fit", 0, EntryKind::File, 3);
        metadata
            .get_mut(offset..offset.saturating_add(4))
            .ok_or_else(invalid)?
            .copy_from_slice(&bytes);
        store.link.transaction(2, 0x1007, Some(ids(&[10])));
        store.link.transaction(3, 0x1008, Some(metadata));
        assert!(run(store.list("")).is_err());
    }
    Ok(())
}
#[test]
fn oversize_files_unsafe_paths_and_ambiguous_names_never_request_object_data() -> Result<()> {
    for path in ["../bad", "/bad", "a//b", "a\\b"] {
        let mut store = opened()?;
        assert!(run(store.read(path, 3)).is_err());
        assert_eq!(store.link.writes.len(), 2);
    }
    let mut store = opened()?;
    store.link.transaction(2, 0x1007, Some(ids(&[10])));
    store
        .link
        .transaction(3, 0x1008, Some(info("dive.fit", 0, EntryKind::File, 4)));
    assert!(run(store.read("dive.fit", 3)).is_err());
    assert_eq!(store.link.writes.len(), 4);
    let mut store = opened()?;
    store.link.transaction(2, 0x1007, Some(ids(&[10, 11])));
    store
        .link
        .transaction(3, 0x1008, Some(info("dive.fit", 0, EntryKind::File, 0)));
    store
        .link
        .transaction(4, 0x1008, Some(info("DIVE.FIT", 0, EntryKind::File, 0)));
    assert!(run(store.list("")).is_err());
    Ok(())
}
#[test]
fn canceled_read_does_not_allow_another_command() -> Result<()> {
    let mut store = opened()?;
    store.link.wait = true;
    let mut future = Box::pin(store.list(""));
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(future);
    store.link.wait = false;
    assert!(run(store.list("")).is_err());
    assert_eq!(store.link.writes.len(), 3);
    Ok(())
}
#[test]
fn storage_selection_and_identifier_bounds_are_enforced() {
    for (selection, success) in [(None, false), (Some(8), true), (Some(9), false)] {
        let mut link = Link::default();
        link.transaction(0, 0x1002, None);
        link.transaction(1, 0x1004, Some(ids(&[7, 8])));
        assert_eq!(
            run(Mtp::open(link, Timer, 64, 1, selection, 16)).is_ok(),
            success
        );
    }
    assert!(identifiers(&ids(&[1, 1]), 2).is_err());
    assert!(identifiers(&ids(&[1, 2]), 1).is_err());
    assert!(identifiers(&[255, 255, 255, 255], 16).is_err());
    let mut link = Link::default();
    assert!(run(Mtp::open(&mut link, Timer, 64, 0, None, 16)).is_err());
    assert_eq!(link.writes.len(), 0);
}
#[test]
fn zero_length_packets_between_stages_are_allowed_but_empty_read_loops_are_bounded() -> Result<()> {
    let mut store = opened()?;
    store
        .link
        .input
        .push_back(container(2, 2, 0x1007, &ids(&[])));
    store.link.input.push_back(Vec::new());
    store.link.input.push_back(container(2, 3, 0x2001, &[]));
    assert_eq!(run(store.list(""))?.len(), 0);
    let mut store = opened()?;
    store
        .link
        .input
        .extend(core::iter::repeat_with(Vec::new).take(33));
    assert!(run(store.list("")).is_err());
    assert!(!store.ready);
    Ok(())
}
