//! Host-supplied access to dive-computer file stores and standard MTP metadata.
pub mod fat;
pub mod mtp;

use crate::Result;
use alloc::{string::String, vec::Vec};
/// Read-only fixed-sector device. Implementations validate ranges before I/O.
#[allow(async_fn_in_trait)]
pub trait BlockDevice {
    /// Number of bytes per logical sector, fixed for the opened device.
    fn sector_size(&self) -> usize;
    /// Number of addressable logical sectors.
    fn sector_count(&self) -> u64;
    /// Reads one complete logical sector, with no writes to the device.
    ///
    /// # Errors
    /// Rejects out-of-range addresses, truncated data and backend failures.
    async fn read_sector(&mut self, lba: u64) -> Result<Vec<u8>>;
}

/// Type of one directory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntryKind {
    /// Ordinary file.
    File,
    /// Child directory.
    Directory,
}
/// A single-component name relative to the directory being listed.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct DirectoryEntry {
    /// Child name. Backends must not include path separators or dot navigation.
    pub name: String,
    /// File or directory.
    pub kind: EntryKind,
}
impl DirectoryEntry {
    /// Describes a child. Protocols validate names again before building paths.
    #[must_use]
    pub const fn new(name: String, kind: EntryKind) -> Self {
        Self { name, kind }
    }
}
/// Mounted filesystem or browser directory-handle access, rooted at a selected device.
/// This trait supplies file access; it is not a USB Mass Storage/SCSI implementation.
#[allow(async_fn_in_trait)]
pub trait FileStore {
    /// Lists direct children with original names, in any order.
    ///
    /// # Errors
    /// Returns missing directory, permission or backend errors.
    async fn list(&mut self, path: &str) -> Result<Vec<DirectoryEntry>>;
    /// Reads a complete file, rejecting it before allocation if its size exceeds `limit`.
    ///
    /// # Errors
    /// Returns missing file, size-limit, permission or backend errors.
    async fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>>;
}
/// Checks whether a device-provided directory entry is one safe path component.
#[must_use]
pub fn is_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| c == '/' || c == '\\' || c == '\0' || c == ':')
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_navigation_and_absolute_names() {
        for name in ["", ".", "..", "a/b", "a\\b", "C:boot", "nul\0x"] {
            assert!(!is_component(name));
        }
        assert!(is_component("00000033.DLF"));
    }
}

impl<T: BlockDevice + ?Sized> BlockDevice for &mut T {
    fn sector_size(&self) -> usize {
        T::sector_size(self)
    }
    fn sector_count(&self) -> u64 {
        T::sector_count(self)
    }
    async fn read_sector(&mut self, lba: u64) -> Result<Vec<u8>> {
        T::read_sector(self, lba).await
    }
}
