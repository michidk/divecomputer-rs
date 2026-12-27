//! Cochran Commander/EMC paced serial sessions and delta-profile parsers.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/cochran-commander.html).
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Error, Result,
    bytes::Reader,
    dive::RawDive,
    ring::Ring,
    transport::{Clock, SerialControl, SerialSettings, StopBits, read_exact},
};
use alloc::{vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
mod parser;
pub use parser::parse;
/// Documented model variants and their memory geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Commander TM SRAM device.
    CommanderTm,
    /// Commander I.
    CommanderI,
    /// Commander II.
    CommanderIi,
    /// EMC-14.
    Emc14,
    /// EMC-16.
    Emc16,
    /// EMC-20H.
    Emc20h,
}
#[derive(Clone, Copy)]
struct Layout {
    base: u32,
    profile_begin: u32,
    profile_end: u32,
    entries: usize,
    header: usize,
    speed: u32,
    fingerprint: usize,
    fingerprint_size: usize,
    start: usize,
    pre: usize,
    end: Option<usize>,
    number: usize,
    count: usize,
    head: usize,
}
impl Model {
    fn layout(self) -> Layout {
        match self {
            Self::CommanderTm => Layout {
                base: 0x0001_0000,
                profile_begin: 0x0001_232b,
                profile_end: 0x0001_8000,
                entries: 100,
                header: 90,
                speed: 9600,
                fingerprint: 15,
                fingerprint_size: 4,
                start: 0,
                pre: 0,
                end: None,
                number: 20,
                count: 0x146,
                head: 0x158,
            },
            Self::CommanderI => Layout {
                base: 0,
                profile_begin: 0x0002_0000,
                profile_end: 0x0010_0000,
                entries: 512,
                header: 256,
                speed: 115_200,
                fingerprint: 12,
                fingerprint_size: 4,
                start: 0,
                pre: 28,
                end: Some(128),
                number: 68,
                count: 0x46,
                head: 0x6c,
            },
            Self::CommanderIi => Layout {
                start: 6,
                pre: 30,
                number: 70,
                fingerprint: 0,
                fingerprint_size: 6,
                ..Self::CommanderI.layout()
            },
            Self::Emc14 => Layout {
                base: 0,
                profile_begin: 0x0002_2000,
                profile_end: 0x0020_0000,
                entries: 256,
                header: 512,
                speed: 850_000,
                fingerprint: 0,
                fingerprint_size: 6,
                start: 6,
                pre: 30,
                end: Some(256),
                number: 86,
                count: 0xd2,
                head: 0x13e,
            },
            Self::Emc16 => Layout {
                profile_begin: 0x0009_4000,
                profile_end: 0x0080_0000,
                entries: 1024,
                ..Self::Emc14.layout()
            },
            Self::Emc20h => Layout {
                profile_end: 0x0100_0000,
                ..Self::Emc16.layout()
            },
        }
    }
    fn emc(self) -> bool {
        matches!(self, Self::Emc14 | Self::Emc16 | Self::Emc20h)
    }
}
/// Explicit choice for Commander TM's disputed configuration write-head encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TmWriteHead {
    /// Big-endian u16 at 0x158.
    BigEndian16,
    /// Word-swapped big-endian u32 at 0x158.
    WordBigEndian32,
}
/// Civil epoch interpretation for Commander tick counters, whose time zone is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TickEpoch {
    /// Keep the counter raw; no wall-clock date is invented.
    Unknown,
    /// Add ticks to local 1992-01-01 00:00.
    LocalMidnight,
    /// Use the alternative reference's five-hour shift as civil time.
    FiveHourShift,
}
/// Optional interpretation of the uncertain EMC 24-sample decompression cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EmcCycle {
    /// Keep uncertain cycle bytes only in raw records.
    Raw,
    /// Decode the factual cycle table's NDL/stop-time interpretation.
    Interpret,
}
/// Parsing/download context. All unresolved format choices are explicit.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Context {
    /// Device format.
    pub model: Model,
    /// Commander epoch interpretation.
    pub epoch: TickEpoch,
    /// TM write-head interpretation.
    pub tm_head: TmWriteHead,
    /// Interpretation of uncertain EMC cycle bytes.
    pub emc_cycle: EmcCycle,
}
impl Context {
    /// Selects an established model and leaves tick-counter dates unresolved.
    #[must_use]
    pub const fn new(model: Model) -> Self {
        Self {
            model,
            epoch: TickEpoch::Unknown,
            tm_head: TmWriteHead::BigEndian16,
            emc_cycle: EmcCycle::Raw,
        }
    }
}
fn word_big_endian(reader: &Reader<'_>, offset: usize) -> Result<u32> {
    let [a, b, c, d] = reader.field::<4>(offset)?;
    Ok(u32::from_be_bytes([c, d, a, b]))
}
/// Decodes a 67-byte identification block without requiring copyright text.
///
/// # Errors
/// Rejects wrong block sizes and unknown three-byte model identifiers.
pub fn identify_block(data: &[u8]) -> Result<Model> {
    if data.len() != 67 {
        return Err(invalid("ID block size"));
    }
    match &Reader::new(data).field::<3>(61)? {
        [0x0a, b'1', b'2'] => Ok(Model::CommanderTm),
        [0x11, b'2', b'1'] => Ok(Model::CommanderI),
        [0x11, b'2', b'2'] => Ok(Model::CommanderIi),
        b"730" | b"731" => Ok(Model::Emc14),
        b"A30" | b"A31" => Ok(Model::Emc16),
        b"230" | b"231" | [0x40, b'3', b'0'] => Ok(Model::Emc20h),
        _ => Err(Error::Unsupported("Cochran model ID")),
    }
}
/// Serial session; commands always use 9600 8N2 and per-byte 16-ms pacing.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    context: Context,
    failed: bool,
}
impl<S: SerialControl, C: Clock> Session<S, C> {
    /// Creates a session. `identify` verifies the caller-selected context model.
    pub const fn new(stream: S, clock: C, context: Context) -> Self {
        Self {
            stream,
            clock,
            context,
            failed: false,
        }
    }
    async fn configure(&mut self, baud: u32) -> Result<()> {
        let mut settings = SerialSettings::new(baud)?;
        settings.stop_bits = StopBits::Two;
        self.stream.configure(settings).await
    }
    async fn wake(&mut self) -> Result<()> {
        self.configure(9600).await?;
        self.stream.send_break(Duration::from_millis(16)).await?;
        self.stream.purge().await?;
        let mut heartbeat = [0];
        read_exact(&mut self.stream, &mut heartbeat, Duration::from_secs(5)).await?;
        if heartbeat != [0xaa] {
            return Err(invalid("heartbeat must be AA"));
        }
        Ok(())
    }
    async fn send(&mut self, command: &[u8]) -> Result<()> {
        for byte in command {
            self.stream.write(core::slice::from_ref(byte)).await?;
            self.clock.sleep(Duration::from_millis(16)).await;
        }
        Ok(())
    }
    async fn read_command(&mut self, command: &[u8], length: usize, speed: u32) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("failed/interrupted session"));
        }
        self.failed = true;
        for attempt in 0..3 {
            let result = self.read_once(command, length, speed).await;
            if result.is_ok() {
                self.failed = false;
                return result;
            }
            if attempt == 2 || !matches!(result, Err(Error::Timeout | Error::Protocol(_))) {
                return result;
            }
        }
        Err(invalid("read retry exhaustion"))
    }
    async fn read_once(&mut self, command: &[u8], length: usize, speed: u32) -> Result<Vec<u8>> {
        self.clock.sleep(Duration::from_millis(550)).await;
        self.wake().await?;
        self.send(command).await?;
        if speed != 9600 {
            self.clock.sleep(Duration::from_millis(45)).await;
            self.configure(speed).await?;
        }
        let mut data = vec![0; length];
        read_exact(&mut self.stream, &mut data, Duration::from_secs(5)).await?;
        Ok(data)
    }
    /// Wakes and reads the documented ID addresses; verifies the selected model.
    ///
    /// # Errors
    /// Returns unsupported model strings, model disagreement and serial failures.
    pub async fn identify(&mut self) -> Result<Vec<u8>> {
        let mut data = self
            .read_command(&[5, 0x9d, 0xff, 0, 67, 0], 67, 9600)
            .await?;
        if !data.starts_with(b"(C)") {
            data = self
                .read_command(&[5, 0xbd, 0x7f, 0, 67, 0], 67, 9600)
                .await?;
        }
        if identify_block(&data)? != self.context.model {
            self.failed = true;
            return Err(invalid("identified model differs from context"));
        }
        Ok(data)
    }
    /// Reads configuration pages at low speed, preserving all undecoded words.
    ///
    /// # Errors
    /// Reports serial failures and interrupted sessions.
    pub async fn configuration(&mut self) -> Result<Vec<u8>> {
        let mut config = Vec::new();
        if self.context.model == Model::CommanderTm {
            return self.read_command(&[0x96], 512, 9600).await;
        }
        for page in 0..2 {
            config.extend_from_slice(&self.read_command(&[0x96, page], 512, 9600).await?);
        }
        Ok(config)
    }
    /// Dumps the selected logbook/profile address span with the documented speed switch.
    ///
    /// # Errors
    /// Propagates serial/heartbeat failures and malformed command bounds.
    pub async fn dump(&mut self) -> Result<Vec<u8>> {
        let layout = self.context.model.layout();
        let length = layout.profile_end.saturating_sub(layout.base);
        let command = memory_command(self.context.model, layout.base, length)?;
        self.read_command(
            &command,
            usize::try_from(length).map_err(|_| invalid("dump length"))?,
            layout.speed,
        )
        .await
    }
    /// Reads config and dump, then emits newest first with incremental and callback stops.
    ///
    /// # Errors
    /// Returns transport failures or invalid configuration/logbook data.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if delivery.cancelled() {
            return Ok(delivery.finish());
        }
        let config = self.configuration().await?;
        if delivery.cancelled() {
            return Ok(delivery.finish());
        }
        let image = self.dump().await?;
        for record in extract(&config, &image, &self.context, fingerprint)? {
            if delivery.cancelled() || delivery.push(record).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
    /// Returns transport and clock. Cochran has no shutdown command; backend disconnects.
    pub fn into_inner(self) -> (S, C) {
        (self.stream, self.clock)
    }
}
/// Encodes a model-specific memory read; transport sends each byte separately.
///
/// # Errors
/// Rejects zero lengths and values that exceed low-speed/24-bit command fields.
pub fn memory_command(model: Model, address: u32, length: u32) -> Result<Vec<u8>> {
    if length == 0 {
        return Err(invalid("memory read length must be positive"));
    }
    let a = address.to_le_bytes();
    let n = length.to_le_bytes();
    if model == Model::CommanderTm {
        if address > 0x00ff_ffff || length > 65_535 {
            return Err(invalid("TM read bounds"));
        }
        let mut command = vec![5];
        command.extend_from_slice(Reader::new(&a).slice(0, 3)?);
        command.extend_from_slice(Reader::new(&n).slice(0, 2)?);
        Ok(command)
    } else if model.emc() {
        let mut command = vec![0x15];
        command.extend_from_slice(&a);
        command.extend_from_slice(&n);
        command.push(5);
        Ok(command)
    } else {
        if address > 0x00ff_ffff || length > 0x00ff_ffff {
            return Err(invalid("Commander 24-bit read bounds"));
        }
        let mut command = vec![0x15];
        command.extend_from_slice(Reader::new(&a).slice(0, 3)?);
        command.extend_from_slice(Reader::new(&n).slice(0, 3)?);
        command.push(4);
        Ok(command)
    }
}
fn pointer(entry: &[u8], offset: usize, layout: Layout, model: Model) -> Result<u32> {
    let reader = Reader::new(entry);
    let relative = if model == Model::CommanderTm {
        u32::from(reader.u16_le(offset)?)
    } else {
        reader.u32_le(offset)?
    };
    layout
        .base
        .checked_add(relative)
        .ok_or_else(|| invalid("relative pointer overflow"))
}
/// Extracts entry-plus-profile records. Invalid or overwritten profiles retain only
/// their logbook entries. TM corrupt entries are skipped using the dive-number rule.
///
/// # Errors
/// Rejects invalid dump/config sizes, write heads and fingerprint lengths.
pub fn extract(
    config: &[u8],
    image: &[u8],
    context: &Context,
    fingerprint: Option<&[u8]>,
) -> Result<Vec<RawDive>> {
    let model = context.model;
    let layout = model.layout();
    let expected_config = if model == Model::CommanderTm {
        512
    } else {
        1024
    };
    if config.len() != expected_config
        || image.len()
            != usize::try_from(layout.profile_end.saturating_sub(layout.base))
                .map_err(|_| invalid("dump length"))?
        || fingerprint.is_some_and(|f| f.len() != layout.fingerprint_size)
    {
        return Err(invalid("config/dump/fingerprint size"));
    }
    let config_reader = Reader::new(config);
    let count = if model.emc() {
        config_reader.u16_le(layout.count)?
    } else {
        config_reader.u16_be(layout.count)?
    };
    if count == 0 {
        return Ok(Vec::new());
    }
    let relative = if model.emc() {
        config_reader.u32_le(layout.head)?
    } else if model == Model::CommanderTm && context.tm_head == TmWriteHead::BigEndian16 {
        u32::from(config_reader.u16_be(layout.head)?)
    } else {
        word_big_endian(&config_reader, layout.head)?
    };
    let cursor = layout
        .base
        .checked_add(relative)
        .ok_or_else(|| invalid("write head overflow"))?;
    let ring = Ring::new(layout.profile_begin, layout.profile_end)?;
    if !ring.contains(cursor) {
        return Err(invalid("profile write head outside ring"));
    }
    let count = usize::from(count);
    let head = if count <= layout.entries {
        count
    } else {
        count
            .checked_rem(layout.entries)
            .ok_or_else(|| invalid("zero logbook capacity"))?
    };
    let reader = Reader::new(image);
    let mut output = Vec::new();
    let capacity = ring.len();
    let previous = cursor;
    let walk = WalkContext {
        model,
        layout,
        ring,
        head,
        count,
        reader,
        fingerprint,
    };
    walk_records(&walk, cursor, capacity, previous, &mut output)?;
    Ok(output)
}
fn append_profile(
    output: &mut Vec<u8>,
    reader: &Reader<'_>,
    ring: Ring,
    start: u32,
    length: u32,
    base: u32,
) -> Result<()> {
    let (first, second) = ring.segments(start, length)?;
    for segment in core::iter::once(first).chain(second) {
        let offset = segment
            .start
            .checked_sub(base)
            .ok_or_else(|| invalid("dump-relative address"))?;
        output.extend_from_slice(
            reader.slice(
                usize::try_from(offset).map_err(|_| invalid("profile address"))?,
                usize::try_from(segment.end.saturating_sub(segment.start))
                    .map_err(|_| invalid("profile length"))?,
            )?,
        );
    }
    Ok(())
}

struct WalkContext<'a> {
    model: Model,
    layout: Layout,
    ring: Ring,
    head: usize,
    count: usize,
    reader: Reader<'a>,
    fingerprint: Option<&'a [u8]>,
}
fn walk_records(
    walk: &WalkContext<'_>,
    mut cursor: u32,
    mut capacity: u32,
    mut previous: u32,
    output: &mut Vec<RawDive>,
) -> Result<()> {
    let model = walk.model;
    let layout = walk.layout;
    let ring = walk.ring;
    let head = walk.head;
    let count = walk.count;
    let reader = &walk.reader;
    let fingerprint = walk.fingerprint;
    let mut available = true;
    for i in 0..count.min(layout.entries) {
        let slot = head
            .saturating_add(layout.entries)
            .saturating_sub(i.saturating_add(1))
            .checked_rem(layout.entries)
            .ok_or_else(|| invalid("zero logbook capacity"))?;
        let entry = reader.slice(slot.saturating_mul(layout.header), layout.header)?;
        let entry_reader = Reader::new(entry);
        let start = pointer(entry, layout.start, layout, model)?;
        if model == Model::CommanderTm
            && (!ring.contains(start)
                || usize::from(entry_reader.u16_le(layout.number)?) % 100 != slot)
        {
            continue;
        }
        let fp = entry_reader
            .slice(layout.fingerprint, layout.fingerprint_size)?
            .to_vec();
        if fingerprint == Some(fp.as_slice()) {
            break;
        }
        let pre = pointer(entry, layout.pre, layout, model)?;
        let end = if let Some(offset) = layout.end {
            let value = entry_reader.u32_le(offset)?;
            if value == u32::MAX {
                cursor
            } else {
                layout
                    .base
                    .checked_add(value)
                    .ok_or_else(|| invalid("profile end overflow"))?
            }
        } else {
            cursor
        };
        let mut data = entry.to_vec();
        let valid = ring.contains(start)
            && ring.contains(end)
            && ring.contains(pre)
            && ring.contains(previous);
        if valid && available {
            if i == 0 && model != Model::CommanderTm {
                let erase = ring.increment(cursor, 8192u32.saturating_sub(cursor % 4096))?;
                capacity = capacity.saturating_sub(ring.distance(end, erase)?);
            }
            let distance = ring.distance(pre, previous)?;
            if let Some(remaining) = capacity.checked_sub(distance) {
                capacity = remaining;
                let length = ring.distance(start, end)?;
                let tail = ring.distance(end, cursor)?;
                if length.saturating_add(tail) <= ring.len() {
                    append_profile(&mut data, reader, ring, start, length, layout.base)?;
                }
                previous = pre;
            } else {
                available = false;
                capacity = 0;
            }
        } else {
            available = false;
            capacity = 0;
        }
        cursor = if ring.contains(start) { start } else { cursor };
        output.push(RawDive::new(fp, data));
    }
    Ok(())
}
