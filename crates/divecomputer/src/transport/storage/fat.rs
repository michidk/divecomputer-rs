//! Read-only FAT12/16/32 traversal over a selected partition's logical sectors.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/transports/usb-storage-mtp.html#4-fat-file-system-summary).
//! The host supplies the partition start and exclusively owns the block device.
//! Names use validated UTF-16 long names or ASCII 8.3 names. OEM code pages,
//! exFAT, GPT discovery and filesystem mutation are outside this module.
use super::{BlockDevice, DirectoryEntry, EntryKind, FileStore, is_component};
use crate::{Error, Result, bytes::Reader};
use alloc::{collections::BTreeSet, format, string::String, vec::Vec};
fn invalid(field: &str) -> Error {
    crate::error::invalid(format!("FAT {field}"))
}
mod directory;
mod layout;
use directory::Directory;
use layout::Kind;
pub use layout::Layout;

/// Host bounds for directory scanning and cluster traversal.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Limits {
    directory_bytes: usize,
    entries: usize,
    chain_clusters: usize,
}
impl Limits {
    /// Sets directory bytes (32..16 MiB), retained entries (1..65536) and
    /// traversed clusters per operation (1..65536).
    ///
    /// # Errors
    /// Rejects zero or excessive limits.
    pub fn new(directory_bytes: usize, entries: usize, chain_clusters: usize) -> Result<Self> {
        if !(32..=16_777_216).contains(&directory_bytes)
            || !(1..=65536).contains(&entries)
            || !(1..=65536).contains(&chain_clusters)
        {
            return Err(invalid("host limits"));
        }
        Ok(Self {
            directory_bytes,
            entries,
            chain_clusters,
        })
    }
}
/// A selected FAT partition, exposed through the shared read-only file interface.
/// No filesystem writes or device-global partition selection occur.
pub struct Fat<D> {
    device: D,
    start: u64,
    layout: Layout,
    limits: Limits,
}
#[derive(Clone, Debug)]
struct Record {
    name: String,
    kind: EntryKind,
    cluster: u32,
    size: u32,
}
impl<D> Fat<D> {
    /// Returns the block backend for awaited transport cleanup.
    #[must_use]
    pub fn into_inner(self) -> D {
        self.device
    }
}
impl<D: BlockDevice> Fat<D> {
    /// Opens a partition beginning at `start` device sectors. Pass a borrowed
    /// device to retain transport cleanup on failure or cancellation.
    ///
    /// # Errors
    /// Rejects invalid BPB/partition ranges and backend errors.
    pub async fn open(mut device: D, start: u64, limits: Limits) -> Result<Self> {
        let available = device
            .sector_count()
            .checked_sub(start)
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("partition start"))?;
        let boot = device.read_sector(start).await?;
        let layout = Layout::decode(&boot, device.sector_size(), available)?;
        Ok(Self {
            device,
            start,
            layout,
            limits,
        })
    }
    async fn sector(&mut self, relative: u32) -> Result<Vec<u8>> {
        if relative >= self.layout.total {
            return Err(invalid("sector range"));
        }
        let lba = self
            .start
            .checked_add(u64::from(relative))
            .ok_or_else(|| invalid("sector address"))?;
        let data = self.device.read_sector(lba).await?;
        if data.len() != self.layout.sector_size {
            return Err(invalid("short sector"));
        }
        Ok(data)
    }
    async fn fat_bytes(&mut self, offset: u32, width: usize) -> Result<Vec<u8>> {
        let bps = self.layout.sector_size;
        let offset = usize::try_from(offset).map_err(|_| invalid("FAT offset"))?;
        let first = offset
            .checked_div(bps)
            .ok_or_else(|| invalid("sector divisor"))?;
        let within = offset
            .checked_rem(bps)
            .ok_or_else(|| invalid("sector remainder"))?;
        let mut bytes = Vec::with_capacity(width);
        let mut sector = u32::try_from(first).map_err(|_| invalid("FAT sector"))?;
        let mut within = within;
        while bytes.len() < width {
            if sector >= self.layout.fat_sectors {
                return Err(invalid("FAT entry range"));
            }
            let data = self
                .sector(
                    self.layout
                        .fat_start
                        .checked_add(sector)
                        .ok_or_else(|| invalid("FAT sector"))?,
                )
                .await?;
            let tail = data.get(within..).ok_or_else(|| invalid("FAT byte"))?;
            let take = tail.len().min(width.saturating_sub(bytes.len()));
            bytes.extend_from_slice(tail.get(..take).ok_or_else(|| invalid("FAT bytes"))?);
            sector = sector.checked_add(1).ok_or_else(|| invalid("FAT sector"))?;
            within = 0;
        }
        Ok(bytes)
    }
    async fn next(&mut self, cluster: u32) -> Result<Option<u32>> {
        self.layout.cluster_sector(cluster)?;
        let offset = match self.layout.kind {
            Kind::Fat12 => cluster.checked_add(cluster / 2),
            Kind::Fat16 => cluster.checked_mul(2),
            Kind::Fat32 => cluster.checked_mul(4),
        }
        .ok_or_else(|| invalid("FAT entry offset"))?;
        let width = if self.layout.kind == Kind::Fat32 {
            4
        } else {
            2
        };
        let bytes = self.fat_bytes(offset, width).await?;
        let r = Reader::new(&bytes);
        let (value, end, bad) = match self.layout.kind {
            Kind::Fat12 => {
                let word = u32::from(r.u16_le(0)?);
                (
                    if cluster & 1 == 0 {
                        word & 0xfff
                    } else {
                        word >> 4
                    },
                    0xff8,
                    0xff0,
                )
            }
            Kind::Fat16 => (u32::from(r.u16_le(0)?), 0xfff8, 0xfff0),
            Kind::Fat32 => (r.u32_le(0)? & 0x0fff_ffff, 0x0fff_fff8, 0x0fff_fff0),
        };
        if value >= end {
            return Ok(None);
        }
        if value < 2 || value >= bad {
            return Err(invalid("free, bad or reserved chain"));
        }
        self.layout.cluster_sector(value)?;
        Ok(Some(value))
    }
    async fn records(&mut self, cluster: Option<u32>) -> Result<Vec<Record>> {
        let mut decoder = Directory::default();
        let mut seen = BTreeSet::new();
        let mut current = cluster;
        let mut scanned = 0usize;
        loop {
            let (first, sectors) = match current {
                Some(c) => {
                    if seen.len() >= self.limits.chain_clusters || !seen.insert(c) {
                        return Err(invalid("directory chain limit or cycle"));
                    }
                    (self.layout.cluster_sector(c)?, self.layout.cluster_sectors)
                }
                None => (self.layout.root_start, self.layout.root_sectors),
            };
            for index in 0..sectors {
                let data = self
                    .sector(
                        first
                            .checked_add(index)
                            .ok_or_else(|| invalid("directory sector"))?,
                    )
                    .await?;
                for entry in data.as_chunks::<32>().0 {
                    scanned = scanned
                        .checked_add(32)
                        .ok_or_else(|| invalid("directory bytes"))?;
                    if scanned > self.limits.directory_bytes {
                        return Err(invalid("directory byte limit"));
                    }
                    if decoder.push(entry, self.limits.entries, self.layout.kind)? {
                        return Ok(decoder.records);
                    }
                }
            }
            let Some(cluster) = current else { break };
            current = self.next(cluster).await?;
            if current.is_none() {
                break;
            }
        }
        if !decoder.long.is_empty() {
            return Err(invalid("orphan long name"));
        }
        Ok(decoder.records)
    }
    fn root(&self) -> Option<u32> {
        if self.layout.kind == Kind::Fat32 {
            Some(self.layout.root_cluster)
        } else {
            None
        }
    }
    async fn resolve(&mut self, path: &str) -> Result<Option<Record>> {
        if path.is_empty() {
            return Ok(None);
        }
        let mut directory = self.root();
        let mut result = None;
        let parts: Vec<_> = path.split('/').take(33).collect();
        if parts.len() > 32 || parts.iter().any(|p| !is_component(p)) {
            return Err(invalid("path"));
        }
        for part in parts {
            if result
                .as_ref()
                .is_some_and(|r: &Record| r.kind != EntryKind::Directory)
            {
                return Err(invalid("path through file"));
            }
            let record = self
                .records(directory)
                .await?
                .into_iter()
                .find(|r| r.name.eq_ignore_ascii_case(part))
                .ok_or_else(|| invalid("missing path"))?;
            if record.kind == EntryKind::Directory {
                self.layout.cluster_sector(record.cluster)?;
            }
            directory = Some(record.cluster);
            result = Some(record);
        }
        Ok(result)
    }
}
impl<D: BlockDevice> FileStore for Fat<D> {
    async fn list(&mut self, path: &str) -> Result<Vec<DirectoryEntry>> {
        let record = self.resolve(path).await?;
        let cluster = match record {
            Some(r) if r.kind == EntryKind::Directory => Some(r.cluster),
            Some(_) => return Err(invalid("listing a file")),
            None => self.root(),
        };
        Ok(self
            .records(cluster)
            .await?
            .into_iter()
            .map(|r| DirectoryEntry::new(r.name, r.kind))
            .collect())
    }
    async fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>> {
        let record = self
            .resolve(path)
            .await?
            .ok_or_else(|| invalid("reading root"))?;
        let size = usize::try_from(record.size).map_err(|_| invalid("file size"))?;
        if record.kind != EntryKind::File || size > limit {
            return Err(invalid("file size limit or directory"));
        }
        let mut bytes = Vec::with_capacity(size);
        let mut cluster = record.cluster;
        let mut seen = BTreeSet::new();
        if size == 0 {
            return Ok(bytes);
        }
        loop {
            if seen.len() >= self.limits.chain_clusters || !seen.insert(cluster) {
                return Err(invalid("file chain limit or cycle"));
            }
            let first = self.layout.cluster_sector(cluster)?;
            if bytes.len() < size {
                for index in 0..self.layout.cluster_sectors {
                    let sector = self
                        .sector(
                            first
                                .checked_add(index)
                                .ok_or_else(|| invalid("file sector"))?,
                        )
                        .await?;
                    let take = sector.len().min(size.saturating_sub(bytes.len()));
                    bytes.extend_from_slice(
                        sector.get(..take).ok_or_else(|| invalid("file bytes"))?,
                    );
                    if bytes.len() == size {
                        break;
                    }
                }
            }
            match self.next(cluster).await? {
                Some(next) => cluster = next,
                None if bytes.len() == size => return Ok(bytes),
                None => return Err(invalid("truncated file chain")),
            }
        }
    }
}
#[cfg(test)]
mod tests;
