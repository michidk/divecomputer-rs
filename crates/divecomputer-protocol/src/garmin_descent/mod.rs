//! Garmin FIT dive activities and GFDI file transfer.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/garmin-descent.html).
use alloc::{format, vec::Vec};
use divecomputer_core::{Error, Result, bytes::Reader, dive::Dive};
mod fit;
mod gfdi;
mod log;
pub mod multilink;
pub use gfdi::{Session, decode_message, encode_message};
fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Garmin: {message}"))
}
/// Parses a complete FIT activity. Multiple apnea dives remain one activity recording.
/// Use [`parse_dives`] to select explicitly indexed apnea lap dives.
/// Unknown FIT fields are skipped according to their definitions; retain original bytes.
///
/// # Errors
/// Rejects invalid CRC/definitions, timestamps, gas references and non-dive activities.
pub fn parse(data: &[u8]) -> Result<Dive> {
    log::parse(data)
}
/// Parses an activity into at most `maximum_dives` dives, in recorded start order.
/// Freedive activities split only at explicitly indexed lap intervals with matching
/// dive summaries. Samples and events outside those intervals are omitted. Shared
/// endpoints belong to the later lap. Each dive uses its lap start clock and GPS,
/// lap elapsed duration or summary bottom time, and matching summary depth/number.
/// Common device, gas, tank and zone metadata retain their indices; tank endpoints
/// come from selected pressure samples. Session aggregate metadata is excluded.
/// Other activities and apnea recordings without indexed lap summaries return one
/// activity, as [`parse`] does. No depth or unindexed message-order split is inferred.
///
/// # Errors
/// Rejects a zero or exceeded dive limit, invalid FIT data, duplicate indices or
/// summaries, missing referenced intervals, unsupported summary references, and
/// reversed or overlapping selected intervals, or mixed indexed/unindexed summaries.
pub fn parse_dives(data: &[u8], maximum_dives: usize) -> Result<Vec<Dive>> {
    log::parse_dives(data, maximum_dives)
}
/// Reads mounted Garmin/Activity FIT files, newest first by FIT content timestamps.
/// Supports a Primary prefix. `file_limit` and `file_count` bound host reads and storage.
/// The fingerprint is the UTC FIT start timestamp in four little-endian bytes.
///
/// # Errors
/// Rejects unsafe or ambiguous file names, invalid FIT files and limits.
pub async fn download_files(
    store: &mut impl divecomputer_core::transport::storage::FileStore,
    since: Option<u32>,
    file_limit: usize,
    file_count: usize,
    mut callback: impl FnMut(divecomputer_core::dive::RawDive) -> core::ops::ControlFlow<()>,
) -> Result<()> {
    use divecomputer_core::transport::storage::{EntryKind, is_component};
    let mut directories = alloc::vec![alloc::string::String::new()];
    let mut records = Vec::new();
    let mut inspected = 0usize;
    while let Some(root) = directories.pop() {
        let entries = store.list(&root).await?;
        let mut names = alloc::collections::BTreeSet::new();
        for entry in entries {
            if !is_component(&entry.name) || !names.insert(entry.name.to_ascii_lowercase()) {
                return Err(invalid("unsafe or ambiguous file component"));
            }
            let path = if root.is_empty() {
                entry.name.clone()
            } else {
                format!("{root}/{}", entry.name)
            };
            if entry.kind == EntryKind::Directory
                && ((root.is_empty()
                    && matches!(
                        entry.name.to_ascii_lowercase().as_str(),
                        "garmin" | "primary"
                    ))
                    || (root.eq_ignore_ascii_case("primary")
                        && entry.name.eq_ignore_ascii_case("garmin"))
                    || ((root.eq_ignore_ascii_case("garmin")
                        || root.eq_ignore_ascii_case("primary/garmin"))
                        && entry.name.eq_ignore_ascii_case("activity")))
            {
                directories.push(path);
            } else if entry.kind == EntryKind::File
                && (root.eq_ignore_ascii_case("garmin/activity")
                    || root.eq_ignore_ascii_case("primary/garmin/activity"))
                && entry.name.to_ascii_lowercase().ends_with(".fit")
            {
                inspected = inspected.saturating_add(1);
                if inspected > file_count {
                    return Err(invalid("FIT file count"));
                }
                let bytes = store.read(&path, file_limit).await?;
                match log::inspect(&bytes)? {
                    Some(time) if since.is_none_or(|known| time > known) => {
                        records.push((time, path));
                    }
                    _ => {}
                }
            }
        }
    }
    records.sort_by_key(|entry| core::cmp::Reverse(entry.0));
    for (time, path) in records {
        let bytes = store.read(&path, file_limit).await?;
        if log::inspect(&bytes)? != Some(time) {
            return Err(invalid("FIT file changed during enumeration"));
        }
        if callback(divecomputer_core::dive::RawDive::new(
            time.to_le_bytes().to_vec(),
            bytes,
        ))
        .is_break()
        {
            break;
        }
    }
    Ok(())
}
