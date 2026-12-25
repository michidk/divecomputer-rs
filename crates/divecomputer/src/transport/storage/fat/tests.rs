//! Sparse synthetic FAT volumes, not hardware images.
use super::*;
use alloc::{collections::BTreeMap, vec};
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
struct Disk {
    sectors: BTreeMap<u64, Vec<u8>>,
    count: u64,
    reads: Vec<u64>,
}
impl BlockDevice for Disk {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        self.count
    }
    fn read_sector(&mut self, lba: u64) -> impl Future<Output = Result<Vec<u8>>> {
        self.reads.push(lba);
        core::future::ready(if lba >= self.count {
            Err(invalid("test sector"))
        } else {
            Ok(self
                .sectors
                .get(&lba)
                .cloned()
                .unwrap_or_else(|| vec![0; 512]))
        })
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fixture blocked"),
    }
}
fn set(data: &mut [u8], offset: usize, bytes: &[u8]) -> Result<()> {
    data.get_mut(
        offset
            ..offset
                .checked_add(bytes.len())
                .ok_or_else(|| invalid("test offset"))?,
    )
    .ok_or_else(|| invalid("test field"))?
    .copy_from_slice(bytes);
    Ok(())
}
fn disk(kind: Kind) -> Result<Disk> {
    let mut boot = vec![0; 512];
    set(&mut boot, 510, &[0x55, 0xaa])?;
    set(&mut boot, 11, &512u16.to_le_bytes())?;
    set(&mut boot, 13, &[1])?;
    set(&mut boot, 14, &1u16.to_le_bytes())?;
    set(&mut boot, 16, &[1])?;
    let (total, fat): (u32, u32) = match kind {
        Kind::Fat12 => (100, 1),
        Kind::Fat16 => (5000, 20),
        Kind::Fat32 => (70000, 600),
    };
    if kind == Kind::Fat32 {
        set(&mut boot, 36, &fat.to_le_bytes())?;
        set(&mut boot, 44, &2u32.to_le_bytes())?;
    } else {
        set(&mut boot, 17, &16u16.to_le_bytes())?;
        set(
            &mut boot,
            22,
            &u16::try_from(fat)
                .map_err(|_| invalid("test FAT"))?
                .to_le_bytes(),
        )?;
    }
    set(&mut boot, 32, &total.to_le_bytes())?;
    Ok(Disk {
        sectors: BTreeMap::from([(0, boot)]),
        count: u64::from(total),
        reads: Vec::new(),
    })
}
fn limits() -> Result<Limits> {
    Limits::new(65536, 128, 128)
}
fn entry(name: &[u8; 11], cluster: u32, size: u32, kind: EntryKind) -> Result<Vec<u8>> {
    let mut data = vec![0; 32];
    set(&mut data, 0, name)?;
    set(
        &mut data,
        11,
        &[if kind == EntryKind::Directory {
            0x10
        } else {
            0x20
        }],
    )?;
    set(
        &mut data,
        26,
        &u16::try_from(cluster & 0xffff)
            .map_err(|_| invalid("test cluster"))?
            .to_le_bytes(),
    )?;
    set(
        &mut data,
        20,
        &u16::try_from(cluster >> 16)
            .map_err(|_| invalid("test cluster"))?
            .to_le_bytes(),
    )?;
    set(&mut data, 28, &size.to_le_bytes())?;
    Ok(data)
}
fn write_fat(disk: &mut Disk, layout: &Layout, cluster: u32, value: u32) -> Result<()> {
    let offset = match layout.kind {
        Kind::Fat12 => cluster.saturating_add(cluster / 2),
        Kind::Fat16 => cluster.saturating_mul(2),
        Kind::Fat32 => cluster.saturating_mul(4),
    };
    let offset = usize::try_from(offset).map_err(|_| invalid("test offset"))?;
    let mut field = [0; 4];
    for (i, byte) in field.iter_mut().enumerate() {
        let pos = offset.saturating_add(i);
        let sector = u64::from(layout.fat_start)
            .saturating_add(u64::try_from(pos / 512).map_err(|_| invalid("test sector"))?);
        *byte = *disk
            .sectors
            .entry(sector)
            .or_insert_with(|| vec![0; 512])
            .get(pos % 512)
            .ok_or_else(|| invalid("test byte"))?;
    }
    let encoded = match layout.kind {
        Kind::Fat12 => {
            let old = Reader::new(&field).u16_le(0)?;
            let value = u16::try_from(value).map_err(|_| invalid("test FAT12"))?;
            u32::from(if cluster & 1 == 0 {
                (old & 0xf000) | (value & 0xfff)
            } else {
                (old & 0xf) | ((value & 0xfff) << 4)
            })
        }
        _ => value,
    }
    .to_le_bytes();
    let width = if layout.kind == Kind::Fat32 { 4 } else { 2 };
    for (i, byte) in encoded.iter().take(width).enumerate() {
        let pos = offset.saturating_add(i);
        let sector = u64::from(layout.fat_start)
            .saturating_add(u64::try_from(pos / 512).map_err(|_| invalid("test sector"))?);
        *disk
            .sectors
            .entry(sector)
            .or_insert_with(|| vec![0; 512])
            .get_mut(pos % 512)
            .ok_or_else(|| invalid("test byte"))? = *byte;
    }
    Ok(())
}
fn root(layout: &Layout) -> u64 {
    u64::from(if layout.kind == Kind::Fat32 {
        layout.data_start
    } else {
        layout.root_start
    })
}
#[test]
fn all_three_fat_types_read_directory_and_multicluster_file() -> Result<()> {
    for kind in [Kind::Fat12, Kind::Fat16, Kind::Fat32] {
        let mut disk = disk(kind)?;
        let layout = Layout::decode(
            disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
            512,
            disk.count,
        )?;
        let mut directory = vec![0; 512];
        set(
            &mut directory,
            0,
            &entry(b"DIVE    FIT", 3, 600, EntryKind::File)?,
        )?;
        disk.sectors.insert(root(&layout), directory);
        disk.sectors
            .insert(u64::from(layout.cluster_sector(3)?), vec![0x31; 512]);
        disk.sectors
            .insert(u64::from(layout.cluster_sector(4)?), vec![0x42; 512]);
        write_fat(&mut disk, &layout, 3, 4)?;
        write_fat(
            &mut disk,
            &layout,
            4,
            0x0fff_ffff
                & match kind {
                    Kind::Fat12 => 0xfff,
                    Kind::Fat16 => 0xffff,
                    Kind::Fat32 => u32::MAX,
                },
        )?;
        let mut store = run(Fat::open(disk, 0, limits()?))?;
        assert_eq!(
            run(store.list(""))?
                .first()
                .ok_or_else(|| invalid("entry"))?
                .name,
            "DIVE.FIT"
        );
        let bytes = run(store.read("dive.fit", 600))?;
        assert_eq!(bytes.len(), 600);
        assert_eq!(bytes.get(..512), Some([0x31; 512].as_slice()));
        assert_eq!(bytes.get(512..), Some([0x42; 88].as_slice()));
    }
    Ok(())
}
#[test]
fn file_limits_and_invalid_paths_do_not_read_file_clusters() -> Result<()> {
    let mut disk = disk(Kind::Fat12)?;
    let layout = Layout::decode(
        disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
        512,
        disk.count,
    )?;
    let mut directory = vec![0; 512];
    set(
        &mut directory,
        0,
        &entry(b"DIVE    FIT", 3, 600, EntryKind::File)?,
    )?;
    disk.sectors.insert(root(&layout), directory);
    let mut store = run(Fat::open(disk, 0, limits()?))?;
    for path in ["../bad", "/bad", "a//b"] {
        assert!(run(store.read(path, 600)).is_err());
    }
    assert!(run(store.read("dive.fit", 599)).is_err());
    assert!(
        !store
            .into_inner()
            .reads
            .contains(&u64::from(layout.cluster_sector(3)?))
    );
    Ok(())
}
#[test]
fn cyclic_truncated_and_reserved_file_chains_fail() -> Result<()> {
    for value in [3u32, 0xfff, 0xff7, 0, 0xff0, 99] {
        let mut disk = disk(Kind::Fat12)?;
        let layout = Layout::decode(
            disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
            512,
            disk.count,
        )?;
        let mut directory = vec![0; 512];
        set(
            &mut directory,
            0,
            &entry(b"DIVE    FIT", 3, 1024, EntryKind::File)?,
        )?;
        disk.sectors.insert(root(&layout), directory);
        write_fat(&mut disk, &layout, 3, value)?;
        let mut store = run(Fat::open(disk, 0, limits()?))?;
        assert!(run(store.read("DIVE.FIT", 1024)).is_err());
    }
    Ok(())
}
#[test]
fn bpb_corruption_truncation_and_insufficient_fat_are_rejected() -> Result<()> {
    let disk = disk(Kind::Fat12)?;
    let boot = disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?;
    for length in 0..boot.len() {
        assert!(
            Layout::decode(
                boot.get(..length).ok_or_else(|| invalid("slice"))?,
                512,
                disk.count
            )
            .is_err()
        );
    }
    for (offset, bytes) in [
        (13usize, vec![3]),
        (14, vec![0, 0]),
        (16, vec![0]),
        (22, vec![0, 0]),
        (11, vec![0, 4]),
        (510, vec![0, 0]),
        (32, 100_000u32.to_le_bytes().to_vec()),
    ] {
        let mut boot = boot.clone();
        set(&mut boot, offset, &bytes)?;
        assert!(Layout::decode(&boot, 512, disk.count).is_err());
    }
    Ok(())
}
#[test]
fn fat12_entry_split_across_sector_boundary_is_decoded() -> Result<()> {
    let mut disk = disk(Kind::Fat12)?;
    let boot = disk.sectors.get_mut(&0).ok_or_else(|| invalid("boot"))?;
    set(boot, 22, &2u16.to_le_bytes())?;
    set(boot, 32, &600u32.to_le_bytes())?;
    disk.count = 600;
    let layout = Layout::decode(
        disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
        512,
        disk.count,
    )?;
    write_fat(&mut disk, &layout, 341, 342)?;
    write_fat(&mut disk, &layout, 342, 0xfff)?;
    let mut store = run(Fat::open(disk, 0, limits()?))?;
    assert_eq!(run(store.next(341))?, Some(342));
    assert_eq!(run(store.next(342))?, None);
    Ok(())
}
fn long_entries(name: &str, short: &[u8; 11]) -> Result<Vec<Vec<u8>>> {
    let mut units: Vec<_> = name.encode_utf16().collect();
    units.push(0);
    while units.len() % 13 != 0 {
        units.push(0xffff);
    }
    let checksum = short
        .iter()
        .fold(0u8, |sum, b| sum.rotate_right(1).wrapping_add(*b));
    let count = units.len() / 13;
    let mut result = Vec::new();
    for ordinal in (1..=count).rev() {
        let mut entry = vec![0; 32];
        let order = u8::try_from(ordinal).map_err(|_| invalid("test ordinal"))?;
        set(
            &mut entry,
            0,
            &[order | if ordinal == count { 0x40 } else { 0 }],
        )?;
        set(&mut entry, 11, &[0x0f])?;
        set(&mut entry, 13, &[checksum])?;
        let offset = ordinal.saturating_sub(1).saturating_mul(13);
        for (i, pos) in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30]
            .into_iter()
            .enumerate()
        {
            set(
                &mut entry,
                pos,
                &units
                    .get(offset.saturating_add(i))
                    .ok_or_else(|| invalid("test unit"))?
                    .to_le_bytes(),
            )?;
        }
        result.push(entry);
    }
    Ok(result)
}
#[test]
fn long_names_require_correct_sequence_checksum_and_utf16() -> Result<()> {
    let short = b"LONGDI~1FIT";
    let entries = long_entries("Long diving log.fit", short)?;
    let mut directory = Directory::default();
    for e in &entries {
        assert!(!directory.push(e, 16, Kind::Fat12)?);
    }
    directory.push(&entry(short, 3, 1, EntryKind::File)?, 16, Kind::Fat12)?;
    assert_eq!(
        directory
            .records
            .first()
            .ok_or_else(|| invalid("record"))?
            .name,
        "Long diving log.fit"
    );
    let mut directory = Directory::default();
    for e in &entries {
        directory.push(e, 16, Kind::Fat12)?;
    }
    assert!(
        directory
            .push(
                &entry(b"OTHER   FIT", 3, 1, EntryKind::File)?,
                16,
                Kind::Fat12
            )
            .is_err()
    );
    let mut directory = Directory::default();
    assert!(
        directory
            .push(
                entries.get(1).ok_or_else(|| invalid("entry"))?,
                16,
                Kind::Fat12
            )
            .is_err()
    );
    Ok(())
}
#[test]
fn nested_directories_dot_entries_and_case_ambiguity_are_checked() -> Result<()> {
    let mut disk = disk(Kind::Fat12)?;
    let layout = Layout::decode(
        disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
        512,
        disk.count,
    )?;
    let mut directory = vec![0; 512];
    set(
        &mut directory,
        0,
        &entry(b"GARMIN     ", 3, 0, EntryKind::Directory)?,
    )?;
    disk.sectors.insert(root(&layout), directory);
    let mut directory = vec![0; 512];
    set(
        &mut directory,
        0,
        &entry(b".          ", 3, 0, EntryKind::Directory)?,
    )?;
    set(
        &mut directory,
        32,
        &entry(b"ACTIVITY   ", 4, 0, EntryKind::Directory)?,
    )?;
    disk.sectors
        .insert(u64::from(layout.cluster_sector(3)?), directory);
    let mut directory = vec![0; 512];
    set(
        &mut directory,
        0,
        &entry(b"DIVE    FIT", 5, 0, EntryKind::File)?,
    )?;
    disk.sectors
        .insert(u64::from(layout.cluster_sector(4)?), directory);
    let mut store = run(Fat::open(disk, 0, limits()?))?;
    assert_eq!(run(store.list("garmin/activity"))?.len(), 1);
    assert_eq!(run(store.read("Garmin/Activity/DIVE.FIT", 0))?.len(), 0);
    let mut d = Directory::default();
    let e = entry(b"DIVE    FIT", 3, 0, EntryKind::File)?;
    d.push(&e, 16, Kind::Fat12)?;
    assert!(d.push(&e, 16, Kind::Fat12).is_err());
    Ok(())
}
#[test]
fn directory_byte_entry_and_chain_limits_bound_work() -> Result<()> {
    let mut disk = disk(Kind::Fat12)?;
    let layout = Layout::decode(
        disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
        512,
        disk.count,
    )?;
    let mut directory = vec![0; 512];
    for entry in directory.chunks_exact_mut(32) {
        set(entry, 0, &[0xe5])?;
    }
    disk.sectors.insert(root(&layout), directory);
    let mut store = run(Fat::open(disk, 0, Limits::new(32, 1, 1)?))?;
    assert!(run(store.list("")).is_err());
    let mut d = Directory::default();
    d.push(
        &entry(b"ONE     FIT", 3, 0, EntryKind::File)?,
        1,
        Kind::Fat12,
    )?;
    assert!(
        d.push(
            &entry(b"TWO     FIT", 4, 0, EntryKind::File)?,
            1,
            Kind::Fat12
        )
        .is_err()
    );
    Ok(())
}
#[test]
fn fat32_uses_selected_active_table_and_directory_cycles_fail() -> Result<()> {
    let mut disk = disk(Kind::Fat32)?;
    let boot = disk.sectors.get_mut(&0).ok_or_else(|| invalid("boot"))?;
    set(boot, 16, &[2])?;
    set(boot, 40, &0x81u16.to_le_bytes())?;
    let layout = Layout::decode(
        disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
        512,
        disk.count,
    )?;
    assert_eq!(layout.fat_start, 601);
    write_fat(&mut disk, &layout, 3, 4)?;
    write_fat(&mut disk, &layout, 2, 2)?;
    let mut directory = vec![0; 512];
    for entry in directory.chunks_exact_mut(32) {
        set(entry, 0, &[0xe5])?;
    }
    disk.sectors.insert(root(&layout), directory);
    let mut store = run(Fat::open(disk, 0, limits()?))?;
    assert_eq!(run(store.next(3))?, Some(4));
    assert!(run(store.list("")).is_err());
    Ok(())
}
#[test]
fn partition_start_and_long_names_across_directory_sectors_are_preserved() -> Result<()> {
    let mut disk = disk(Kind::Fat12)?;
    set(
        disk.sectors.get_mut(&0).ok_or_else(|| invalid("boot"))?,
        17,
        &32u16.to_le_bytes(),
    )?;
    let layout = Layout::decode(
        disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
        512,
        disk.count,
    )?;
    let short = b"LONGDI~1FIT";
    let entries = long_entries("Long diving log.fit", short)?;
    let mut first = vec![0; 512];
    for entry in first.chunks_exact_mut(32).take(15) {
        set(entry, 0, &[0xe5])?;
    }
    set(
        &mut first,
        480,
        entries.first().ok_or_else(|| invalid("long entry"))?,
    )?;
    let mut second = vec![0; 512];
    set(
        &mut second,
        0,
        entries.get(1).ok_or_else(|| invalid("long entry"))?,
    )?;
    set(&mut second, 32, &entry(short, 0, 0, EntryKind::File)?)?;
    disk.sectors.insert(root(&layout), first);
    disk.sectors.insert(root(&layout).saturating_add(1), second);
    disk.sectors = core::mem::take(&mut disk.sectors)
        .into_iter()
        .map(|(lba, data)| (lba.saturating_add(2048), data))
        .collect();
    disk.count = disk.count.saturating_add(2048);
    let mut store = run(Fat::open(disk, 2048, limits()?))?;
    let entries = run(store.list(""))?;
    assert_eq!(
        entries.first().ok_or_else(|| invalid("name"))?.name,
        "Long diving log.fit"
    );
    assert_eq!(run(store.read("Long diving log.fit", 0))?.len(), 0);
    assert!(!store.into_inner().reads.contains(&0));
    Ok(())
}
#[test]
fn final_cluster_and_unused_preallocation_tail_are_validated() -> Result<()> {
    for (first, tail, valid) in [
        (0u32, 0, false),
        (0xff7, 0, false),
        (0xff0, 0, false),
        (99, 0, false),
        (3, 0, false),
        (4, 3, false),
        (4, 0, false),
        (4, 0xfff, true),
        (0xfff, 0, true),
    ] {
        let mut disk = disk(Kind::Fat12)?;
        let layout = Layout::decode(
            disk.sectors.get(&0).ok_or_else(|| invalid("boot"))?,
            512,
            disk.count,
        )?;
        let mut directory = vec![0; 512];
        set(
            &mut directory,
            0,
            &entry(b"DIVE    FIT", 3, 1, EntryKind::File)?,
        )?;
        disk.sectors.insert(root(&layout), directory);
        write_fat(&mut disk, &layout, 3, first)?;
        write_fat(&mut disk, &layout, 4, tail)?;
        let mut store = run(Fat::open(disk, 0, limits()?))?;
        assert_eq!(run(store.read("dive.fit", 1)).is_ok(), valid);
    }
    Ok(())
}
#[test]
fn escaped_oem_short_name_is_rejected_without_affecting_long_name_checksum() -> Result<()> {
    let mut name = *b"DIVE    FIT";
    *name.first_mut().ok_or_else(|| invalid("test name"))? = 5;
    let mut directory = Directory::default();
    assert!(matches!(
        directory.push(&entry(&name, 3, 0, EntryKind::File)?, 16, Kind::Fat12),
        Err(Error::Unsupported(_))
    ));
    let mut directory = Directory::default();
    for fragment in long_entries("dívé.fit", &name)? {
        directory.push(&fragment, 16, Kind::Fat12)?;
    }
    directory.push(&entry(&name, 3, 0, EntryKind::File)?, 16, Kind::Fat12)?;
    assert_eq!(
        directory
            .records
            .first()
            .ok_or_else(|| invalid("entry"))?
            .name,
        "dívé.fit"
    );
    Ok(())
}
