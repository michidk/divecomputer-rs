//! XDeep/Genz Black file download and tagged-profile parser.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/xdeep-black.html).
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Result,
    bytes::Reader,
    dive::{Dive, Event, EventKind, GasMix, Sample},
    transport::storage::{DirectoryEntry, EntryKind, FileStore, is_component},
    units::{Depth, GasFraction, Temperature},
};
use alloc::{format, string::String, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
/// The specification leaves tick units unresolved. Callers choose the interpretation.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Timing {
    /// Treat each stored tick as one second and retain every depth record.
    TickSeconds,
    /// Retain ticks 6,11,16,... and advance five seconds per emitted sample.
    LegacyFiveSeconds,
}
/// Exact files comprising one dive. Unknown summary/profile fields remain available.
#[derive(Clone, Debug)]
pub struct Record {
    summary: Vec<u8>,
    profile: Vec<u8>,
}
impl Record {
    /// Borrows SUMMARY.BIN exactly as read.
    #[must_use]
    pub fn summary(&self) -> &[u8] {
        &self.summary
    }
    /// Borrows LOGBOOK.BIN exactly as read.
    #[must_use]
    pub fn profile(&self) -> &[u8] {
        &self.profile
    }
    /// Reads the raw four-byte timestamp used for incremental download.
    ///
    /// # Errors
    /// Rejects truncated summaries.
    pub fn fingerprint(&self) -> Result<[u8; 4]> {
        Reader::new(&self.summary).field(0)
    }
}
fn child(entries: &[DirectoryEntry], name: &str, kind: EntryKind) -> Result<Option<String>> {
    let mut found = None;
    for entry in entries {
        if !is_component(&entry.name) {
            return Err(invalid("unsafe directory component"));
        }
        if entry.kind == kind && entry.name.eq_ignore_ascii_case(name) {
            if found.is_some() {
                return Err(invalid("ambiguous case-insensitive file name"));
            }
            found = Some(entry.name.clone());
        }
    }
    Ok(found)
}
/// Reads all LBDATA dive directories, checking timestamps independently of listing order.
/// Emits newest-first records after collecting summaries. Missing summaries are skipped.
/// `file_limit` bounds each file and `dive_limit` bounds directory enumeration.
///
/// # Errors
/// Rejects unsafe names, duplicate matching file names, truncated summaries and size limits.
/// Missing profiles or backend errors are reported rather than silently dropping dives.
pub async fn download(
    store: &mut impl FileStore,
    file_limit: usize,
    dive_limit: usize,
    fingerprint: Option<&[u8]>,
    cancelled: impl FnMut() -> bool,
    on_dive: impl FnMut(Record) -> ControlFlow<()>,
) -> Result<DownloadOutcome> {
    let fingerprint = crate::download::fingerprint::<4>(fingerprint)?;
    let delivery = Delivery::new(cancelled, on_dive);
    let root = store.list("").await?;
    let root =
        child(&root, "LBDATA", EntryKind::Directory)?.ok_or_else(|| invalid("missing LBDATA"))?;
    let dirs = store.list(&root).await?;
    if dirs.len() > dive_limit {
        return Err(invalid("directory count limit"));
    }
    let known = fingerprint.map(u32::from_le_bytes);
    let mut records = Vec::new();
    for dir in dirs {
        if !is_component(&dir.name) {
            return Err(invalid("unsafe dive directory"));
        }
        if dir.kind != EntryKind::Directory {
            continue;
        }
        let path = format!("{root}/{}", dir.name);
        let files = store.list(&path).await?;
        let Some(summary) = child(&files, "SUMMARY.BIN", EntryKind::File)? else {
            continue;
        };
        let summary = store.read(&format!("{path}/{summary}"), file_limit).await?;
        if summary.len() > file_limit {
            return Err(invalid("summary exceeds host limit"));
        }
        Reader::new(&summary).slice(0, 25)?;
        let timestamp = Reader::new(&summary).u32_le(0)?;
        if known.is_some_and(|value| timestamp <= value) {
            continue;
        }
        let profile = child(&files, "LOGBOOK.BIN", EntryKind::File)?
            .ok_or_else(|| invalid("missing LOGBOOK.BIN"))?;
        records.push((timestamp, summary, format!("{path}/{profile}")));
    }
    records.sort_by_key(|entry| core::cmp::Reverse(entry.0));
    for (_, summary, path) in records {
        let profile = store.read(&path, file_limit).await?;
        if profile.len() > file_limit {
            return Err(invalid("profile exceeds host limit"));
        }
        if delivery.push(Record { summary, profile }).is_break() {
            break;
        }
    }
    Ok(delivery.finish())
}
/// Parses the exact summary/profile pair with explicit uncertain tick interpretation.
/// Temperature records at a tick apply to that tick's depth even when they follow it.
/// Heading is a bookmark event; unknown channels remain vendor events.
///
/// # Errors
/// Rejects truncated summaries/records, decreasing ticks and invalid gas percentages.
pub fn parse(summary: &[u8], profile: &[u8], timing: Timing) -> Result<Dive> {
    let r = Reader::new(summary);
    r.slice(0, 25)?;
    if profile.len() % 4 != 0 {
        return Err(invalid("profile record alignment"));
    }
    let oxygen = r.u8(0x18)?;
    if oxygen > 100 {
        return Err(invalid("oxygen percent"));
    }
    let mut dive = Dive::default();
    dive.start = Some(
        jiff::civil::date(1970, 1, 1)
            .at(0, 0, 0, 0)
            .checked_add(jiff::Span::new().seconds(i64::from(r.u32_le(0)?)))
            .map_err(|_| invalid("calendar range"))?,
    );
    dive.device.brand = Some("Genz / XDeep".into());
    dive.device.model = Some("Black".into());
    dive.max_depth = Some(Depth::from_metres(f64::from(r.u16_le(8)?) / 10.0));
    dive.duration = Some(Duration::from_secs(u64::from(r.u16_le(0x10)?)));
    dive.min_temperature = Some(Temperature::from_celsius(
        (f64::from(r.u16_le(0x12)?) - 1000.0) / 10.0,
    ));
    dive.gas_mixes.push(GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(0.0),
        None,
    ));
    let mut previous = None;
    let mut temperature = None;
    let mut elapsed = 0u64;
    let mut chunks = profile.as_chunks::<4>().0.iter().peekable();
    while let Some(bytes) = chunks.next() {
        let tick = Reader::new(bytes).u16_le(0)?;
        if previous.is_some_and(|last| tick < last) {
            return Err(invalid("decreasing profile tick"));
        }
        previous = Some(tick);
        let mut depth = None;
        let mut heading = None;
        let mut unknown = Vec::new();
        let mut record = Some(bytes);
        while let Some(bytes) = record {
            let word = Reader::new(bytes).u16_le(2)?;
            let value = word >> 4;
            match word & 15 {
                0 => depth = Some(value),
                1 => {
                    temperature = Some(Temperature::from_celsius(
                        (f64::from(value) - 1000.0) / 10.0,
                    ));
                }
                2 if value != 4095 => heading = Some(value),
                2 => {}
                channel => unknown.push((channel, value)),
            }
            record = match chunks.peek() {
                Some(next) if Reader::new(*next).u16_le(0)? == tick => chunks.next(),
                _ => None,
            };
        }
        let time = match timing {
            Timing::TickSeconds => u64::from(tick),
            Timing::LegacyFiveSeconds => {
                if tick <= 1 || tick.saturating_sub(1) % 5 != 0 {
                    continue;
                }
                if depth.is_some() {
                    elapsed = elapsed.saturating_add(5);
                }
                elapsed
            }
        };
        let time = Duration::from_secs(time);
        if let Some(depth) = depth {
            let mut sample = Sample::default();
            sample.time = time;
            sample.depth = Some(Depth::from_metres(f64::from(depth) / 10.0));
            sample.temperature = temperature;
            dive.samples.push(sample);
        }
        if let Some(heading) = heading {
            dive.events.push(Event::new(
                time,
                EventKind::Bookmark {
                    heading: Some(u32::from(heading)),
                },
            ));
        }
        for (code, value) in unknown {
            dive.events.push(Event::new(
                time,
                EventKind::Vendor {
                    code: u32::from(code),
                    value: u32::from(value),
                },
            ));
        }
    }
    Ok(dive)
}
