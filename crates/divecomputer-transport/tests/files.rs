//! Mounted-device filesystem bounds, navigation and symlink regressions.
#![cfg(all(
    feature = "files",
    not(target_os = "wasi"),
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use divecomputer_core::transport::storage::{EntryKind, FileStore};
use divecomputer_transport::files::MountedFiles;
use std::{
    future::Future,
    path::PathBuf,
    task::{Context, Poll, Waker},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("divecomputer-files-{}-{id}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("Garmin")).unwrap();
        std::fs::write(root.join("Garmin/one.fit"), [1, 2, 3]).unwrap();
        Self(root)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("filesystem operation unexpectedly suspended"),
    }
}

#[test]
fn lists_and_reads_with_exact_size_bounds() {
    let root = Fixture::new();
    let mut store = MountedFiles::open(&root.0, 4).unwrap();
    let entries = run(store.list("")).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = entries.first().unwrap();
    assert_eq!(entry.name, "Garmin");
    assert_eq!(entry.kind, EntryKind::Directory);
    assert_eq!(run(store.read("Garmin/one.fit", 3)).unwrap(), [1, 2, 3]);
    assert!(run(store.read("Garmin/one.fit", 2)).is_err());
    assert!(run(store.read("Garmin", 20)).is_err());
}

#[test]
fn rejects_path_navigation_and_listing_overflow() {
    let root = Fixture::new();
    let mut store = MountedFiles::open(&root.0, 1).unwrap();
    for path in [
        "../outside",
        "/etc/passwd",
        "Garmin/../Garmin/one.fit",
        "Garmin//one.fit",
        "Garmin\\one.fit",
        "C:boot",
    ] {
        assert!(run(store.read(path, 1024)).is_err(), "{path}");
    }
    std::fs::write(root.0.join("extra"), []).unwrap();
    assert!(run(store.list("")).is_err());
    assert!(MountedFiles::open(&root.0, 0).is_err());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_entries_and_intermediate_components() {
    let root = Fixture::new();
    std::os::unix::fs::symlink(root.0.join("Garmin"), root.0.join("linked")).unwrap();
    let mut store = MountedFiles::open(&root.0, 4).unwrap();
    assert!(run(store.read("linked/one.fit", 3)).is_err());
    assert!(run(store.list("")).is_err());
}
