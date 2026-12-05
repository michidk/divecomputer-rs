//! Read-only access to a user-selected mounted dive computer.
//!
//! This backend uses blocking OS file calls inside the async `FileStore` interface.
//! Run downloads on a worker thread when the application must keep an event loop
//! responsive. It does not implement USB mass storage or MTP.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use divecomputer_core::{
    Error, Result,
    transport::storage::{DirectoryEntry, EntryKind, FileStore, is_component},
};

/// A read-only directory selected by the caller, with a bound on each directory listing.
///
/// Relative paths use `/`. Symlinks and special files are rejected. The mounted
/// device must not be concurrently modified by an untrusted process: portable
/// `std` path checks cannot prevent another process replacing a checked component.
#[derive(Debug)]
pub struct MountedFiles {
    root: PathBuf,
    max_entries: usize,
}

impl MountedFiles {
    /// Opens an existing directory. `max_entries` bounds retained directory entries.
    ///
    /// # Errors
    /// Rejects a non-directory root, zero limit and OS permission or I/O failures.
    pub fn open(root: impl AsRef<Path>, max_entries: usize) -> Result<Self> {
        if max_entries == 0 {
            return Err(Error::Transport(
                "directory entry limit must be positive".into(),
            ));
        }
        let root = fs::canonicalize(root).map_err(io_error)?;
        if !fs::metadata(&root).map_err(io_error)?.is_dir() {
            return Err(Error::Transport("mounted root is not a directory".into()));
        }
        Ok(Self { root, max_entries })
    }

    fn resolve(&self, relative: &str) -> Result<PathBuf> {
        let mut path = self.root.clone();
        if relative.is_empty() {
            return Ok(path);
        }
        for component in relative.split('/') {
            if !is_component(component) {
                return Err(Error::Transport(
                    "invalid mounted-file path component".into(),
                ));
            }
            path.push(component);
            let metadata = fs::symlink_metadata(&path).map_err(io_error)?;
            if metadata.file_type().is_symlink() {
                return Err(Error::Transport(
                    "mounted-file symlinks are unsupported".into(),
                ));
            }
            if !metadata.is_dir() && !metadata.is_file() {
                return Err(Error::Transport(
                    "mounted-file special entries are unsupported".into(),
                ));
            }
        }
        Ok(path)
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "FileStore is async; this backend documents blocking OS calls"
)]
impl FileStore for MountedFiles {
    async fn list(&mut self, path: &str) -> Result<Vec<DirectoryEntry>> {
        let path = self.resolve(path)?;
        let mut entries = Vec::new();
        for entry in fs::read_dir(path).map_err(io_error)? {
            if entries.len() >= self.max_entries {
                return Err(Error::Transport(
                    "mounted directory entry limit exceeded".into(),
                ));
            }
            let entry = entry.map_err(io_error)?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| Error::Transport("mounted-file name is not valid UTF-8".into()))?;
            if !is_component(&name) {
                return Err(Error::Transport("invalid mounted-file name".into()));
            }
            let file_type = entry.file_type().map_err(io_error)?;
            let kind = if file_type.is_file() {
                EntryKind::File
            } else if file_type.is_dir() {
                EntryKind::Directory
            } else {
                return Err(Error::Transport(
                    "mounted-file symlink or special entry".into(),
                ));
            };
            entries.push(DirectoryEntry::new(name, kind));
        }
        Ok(entries)
    }

    async fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>> {
        let path = self.resolve(path)?;
        let file = File::open(path).map_err(io_error)?;
        let metadata = file.metadata().map_err(io_error)?;
        let limit_u64 = u64::try_from(limit)
            .map_err(|_| Error::Transport("mounted-file limit exceeds u64".into()))?;
        if !metadata.is_file() || metadata.len() > limit_u64 {
            return Err(Error::Transport(
                "mounted file is not regular or exceeds limit".into(),
            ));
        }
        let read_limit = limit_u64
            .checked_add(1)
            .ok_or_else(|| Error::Transport("mounted-file limit is too large".into()))?;
        let mut bytes = Vec::new();
        file.take(read_limit)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() > limit {
            return Err(Error::Transport("mounted file grew beyond limit".into()));
        }
        Ok(bytes)
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "map_err transfers ownership of its error"
)]
fn io_error(error: std::io::Error) -> Error {
    Error::Transport(format!("mounted files: {error}"))
}
