//! Checked FAT BIOS parameter block geometry.
use crate::error::invalid;
use crate::{Result, bytes::Reader};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Fat12,
    Fat16,
    Fat32,
}
/// Validated standard BIOS parameter block layout, relative to a partition.
#[derive(Clone, Debug)]
pub struct Layout {
    pub(super) kind: Kind,
    pub(super) sector_size: usize,
    pub(super) cluster_sectors: u32,
    pub(super) total: u32,
    pub(super) fat_start: u32,
    pub(super) fat_sectors: u32,
    pub(super) root_start: u32,
    pub(super) root_sectors: u32,
    pub(super) root_cluster: u32,
    pub(super) data_start: u32,
    pub(super) clusters: u32,
}
impl Layout {
    /// Decodes a standard BPB. `sector_size` must match the block device;
    /// `available` is the number of device sectors after the partition start.
    ///
    /// # Errors
    /// Rejects inconsistent geometry, insufficient FAT storage, unsupported sector
    /// sizes, reserved cluster ranges, invalid active FAT or out-of-volume roots.
    pub fn decode(data: &[u8], sector_size: usize, available: u64) -> Result<Self> {
        let r = Reader::new(data);
        if !matches!(sector_size, 512 | 1024 | 2048 | 4096)
            || data.len() != sector_size
            || r.u16_le(510)? != 0xaa55
            || usize::from(r.u16_le(11)?) != sector_size
        {
            return Err(invalid("boot sector"));
        }
        let bps = u32::try_from(sector_size).map_err(|_| invalid("sector size"))?;
        let spc = u32::from(r.u8(13)?);
        let reserved = u32::from(r.u16_le(14)?);
        let fats = u32::from(r.u8(16)?);
        let roots = u32::from(r.u16_le(17)?);
        let short_total = u32::from(r.u16_le(19)?);
        let total = if short_total == 0 {
            r.u32_le(32)?
        } else {
            short_total
        };
        let short_fat = u32::from(r.u16_le(22)?);
        let fat_sectors = if short_fat == 0 {
            r.u32_le(36)?
        } else {
            short_fat
        };
        if !spc.is_power_of_two()
            || spc > 128
            || reserved == 0
            || !(1..=2).contains(&fats)
            || fat_sectors == 0
            || total == 0
            || u64::from(total) > available
        {
            return Err(invalid("BPB geometry"));
        }
        let root_sectors = roots
            .checked_mul(32)
            .and_then(|n| n.checked_add(bps.saturating_sub(1)))
            .and_then(|n| n.checked_div(bps))
            .ok_or_else(|| invalid("root size"))?;
        let root_start = fats
            .checked_mul(fat_sectors)
            .and_then(|n| n.checked_add(reserved))
            .ok_or_else(|| invalid("FAT size"))?;
        let data_start = root_start
            .checked_add(root_sectors)
            .ok_or_else(|| invalid("data start"))?;
        let clusters = total
            .checked_sub(data_start)
            .and_then(|n| n.checked_div(spc))
            .filter(|n| *n > 0 && *n < 0x0fff_ffee)
            .ok_or_else(|| invalid("cluster count"))?;
        let kind = if clusters < 4085 {
            Kind::Fat12
        } else if clusters < 65525 {
            Kind::Fat16
        } else {
            Kind::Fat32
        };
        let (root_cluster, active) = Self::roots(r, kind, short_fat, roots, clusters, fats)?;
        let bits = match kind {
            Kind::Fat12 => 12u64,
            Kind::Fat16 => 16,
            Kind::Fat32 => 32,
        };
        let required = u64::from(clusters)
            .checked_add(2)
            .and_then(|n| n.checked_mul(bits))
            .and_then(|n| n.checked_add(7))
            .map(|n| n / 8)
            .ok_or_else(|| invalid("FAT capacity"))?;
        if required > u64::from(fat_sectors).saturating_mul(u64::from(bps)) {
            return Err(invalid("FAT too small"));
        }
        let fat_start = active
            .checked_mul(fat_sectors)
            .and_then(|n| n.checked_add(reserved))
            .ok_or_else(|| invalid("active FAT"))?;
        Ok(Self {
            kind,
            sector_size,
            cluster_sectors: spc,
            total,
            fat_start,
            fat_sectors,
            root_start,
            root_sectors,
            root_cluster,
            data_start,
            clusters,
        })
    }
    fn roots(
        r: Reader<'_>,
        kind: Kind,
        short_fat: u32,
        roots: u32,
        clusters: u32,
        fats: u32,
    ) -> Result<(u32, u32)> {
        Ok(if kind == Kind::Fat32 {
            if short_fat != 0 || roots != 0 || r.u16_le(42)? != 0 {
                return Err(invalid("FAT32 layout"));
            }
            let flags = r.u16_le(40)?;
            let active = if flags & 0x80 == 0 {
                0
            } else {
                u32::from(flags & 15)
            };
            let root = r.u32_le(44)?;
            if active >= fats || !(2..clusters.saturating_add(2)).contains(&root) {
                return Err(invalid("FAT32 root or active FAT"));
            }
            (root, active)
        } else {
            if short_fat == 0 || roots == 0 {
                return Err(invalid("FAT12/16 root"));
            }
            (0, 0)
        })
    }
    pub(super) fn cluster_sector(&self, cluster: u32) -> Result<u32> {
        if !(2..self.clusters.saturating_add(2)).contains(&cluster)
            || cluster
                >= match self.kind {
                    Kind::Fat12 => 0xff0,
                    Kind::Fat16 => 0xfff0,
                    Kind::Fat32 => 0x0fff_fff0,
                }
        {
            return Err(invalid("cluster address"));
        }
        cluster
            .checked_sub(2)
            .and_then(|n| n.checked_mul(self.cluster_sectors))
            .and_then(|n| n.checked_add(self.data_start))
            .ok_or_else(|| invalid("cluster offset"))
    }
}
