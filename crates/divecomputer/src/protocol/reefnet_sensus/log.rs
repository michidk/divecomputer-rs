use super::{Identity, Model};
use crate::error::invalid;
use crate::{
    Result,
    bytes::Reader,
    dive::{Dive, DiveMode, RawDive, Sample},
    units::{Depth, Pressure, Temperature},
};
use alloc::{format, vec::Vec};
use core::time::Duration;

/// Explicit clock correlation and pressure-to-depth assumptions for calendar-free loggers.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ParseOptions {
    /// Handshake identity and its free-running clock reading.
    pub identity: Identity,
    /// Host local wall clock when that handshake was received. No zone is invented.
    pub host_time: jiff::civil::DateTime,
    density: f64,
    surface_pa: f64,
}
impl ParseOptions {
    /// Uses seawater density 1025 kg/m³ and surface pressure 101325 Pa.
    #[must_use]
    pub const fn new(identity: Identity, host_time: jiff::civil::DateTime) -> Self {
        Self {
            identity,
            host_time,
            density: 1025.0,
            surface_pa: 101_325.0,
        }
    }
    /// Sets physical assumptions, in kg/m³ and pascals.
    ///
    /// # Errors
    /// Rejects nonfinite/nonpositive density or pressure.
    pub fn with_water(mut self, density: f64, surface_pa: f64) -> Result<Self> {
        if !density.is_finite() || density <= 0.0 || !surface_pa.is_finite() || surface_pa <= 0.0 {
            return Err(invalid("water density or surface pressure"));
        }
        self.density = density;
        self.surface_pa = surface_pa;
        Ok(self)
    }
}
fn header(model: Model) -> (usize, usize, usize) {
    match model {
        Model::Original => (7, 2, 1),
        Model::Pro => (10, 6, 2),
        Model::Ultra => (16, 4, 4),
    }
}
fn is_header(r: Reader<'_>, offset: usize, model: Model) -> bool {
    match model {
        Model::Original => r.u8(offset) == Ok(0xff) && r.u8(offset.saturating_add(6)) == Ok(0xfe),
        _ => r.slice(offset, 4) == Ok(&[0; 4]),
    }
}
fn original_end(data: &[u8]) -> Result<usize> {
    let r = Reader::new(data);
    let mut cursor = 7usize;
    let mut shallow = 0u8;
    let mut sample = 0usize;
    loop {
        let depth = r.u8(cursor)?;
        cursor = cursor.saturating_add(1);
        if sample % 6 == 0 {
            r.u8(cursor)?;
            cursor = cursor.saturating_add(1);
        }
        shallow = if depth < 16 {
            shallow.saturating_add(1)
        } else {
            0
        };
        sample = sample.saturating_add(1);
        if shallow == 17 {
            return Ok(cursor);
        }
    }
}
fn record_end(data: &[u8], model: Model) -> Result<usize> {
    if model == Model::Original {
        return original_end(data);
    }
    let (size, _, width) = header(model);
    let r = Reader::new(data);
    let marker = if model == Model::Pro {
        &[0xff; 2][..]
    } else {
        &[0xff; 4][..]
    };
    let mut cursor = size;
    loop {
        if r.slice(cursor, width)? == marker {
            return Ok(cursor.saturating_add(width));
        }
        cursor = cursor.saturating_add(width);
    }
}
/// Extracts complete records from chronological device memory, newest first.
/// Wrapped tails and incomplete edge records are skipped; malformed interior candidates
/// are ignored while searching for valid complete headers.
///
/// # Errors
/// Rejects a memory image larger than the variant's physical memory.
pub fn extract(data: &[u8], model: Model) -> Result<Vec<RawDive>> {
    if data.len() > model.memory_size() {
        return Err(invalid("memory image exceeds device capacity"));
    }
    let mut scan = ReverseScan::new(data.len(), model);
    let mut output = Vec::new();
    let _ = scan.advance(data, 0, |record| {
        output.push(record);
        core::ops::ControlFlow::Continue(())
    })?;
    Ok(output)
}
/// Incremental reverse scan of newly received older pages, with one shared work budget.
pub(super) struct ReverseScan {
    model: Model,
    bound: usize,
    next: Option<usize>,
    budget: usize,
}
impl ReverseScan {
    pub(super) fn new(capacity: usize, model: Model) -> Self {
        Self {
            model,
            bound: capacity,
            next: capacity.checked_sub(header(model).0),
            budget: capacity.saturating_mul(4),
        }
    }
    pub(super) fn advance(
        &mut self,
        data: &[u8],
        start: usize,
        mut emit: impl FnMut(RawDive) -> core::ops::ControlFlow<()>,
    ) -> Result<core::ops::ControlFlow<()>> {
        let (_, timestamp, _) = header(self.model);
        let Some(last) = self.next else {
            return Ok(core::ops::ControlFlow::Continue(()));
        };
        let r = Reader::new(data);
        for pos in (start..=last).rev() {
            if pos >= self.bound || !is_header(r, pos, self.model) {
                continue;
            }
            // Page-boundary zero runs are resolved after their preceding byte arrives.
            if self.model == Model::Ultra && pos == start && start > 0 {
                self.next = Some(pos);
                return Ok(core::ops::ControlFlow::Continue(()));
            }
            if self.model == Model::Ultra && pos > 0 && r.u8(pos.saturating_sub(1))? == 0 {
                continue;
            }
            let candidate = data
                .get(pos..self.bound)
                .ok_or_else(|| invalid("candidate bounds"))?;
            let interval = if self.model == Model::Original {
                u16::from(Reader::new(candidate).u8(1)?)
            } else {
                Reader::new(candidate).u16_le(if self.model == Model::Pro { 4 } else { 8 })?
            };
            if interval == 0 {
                continue;
            }
            let result = record_end(candidate, self.model);
            let scanned = match &result {
                Ok(end) => *end,
                Err(_) => candidate.len(),
            };
            self.budget = self
                .budget
                .checked_sub(scanned)
                .ok_or_else(|| invalid("corrupt memory scan budget exceeded"))?;
            if let Ok(end) = result {
                let raw = Reader::new(candidate).slice(0, end)?;
                let record =
                    RawDive::new(Reader::new(raw).slice(timestamp, 4)?.to_vec(), raw.to_vec());
                self.bound = pos;
                if emit(record).is_break() {
                    return Ok(core::ops::ControlFlow::Break(()));
                }
            }
        }
        self.next = start.checked_sub(1);
        Ok(core::ops::ControlFlow::Continue(()))
    }
}
/// Parses one complete record with explicit clock and physical assumptions.
///
/// # Errors
/// Rejects wrong markers, trailing/truncated bytes, zero intervals, invalid Ultra
/// parameters and timestamps beyond the correlated device clock or calendar range.
pub fn parse(data: &[u8], options: &ParseOptions) -> Result<Dive> {
    let model = options.identity.model;
    let r = Reader::new(data);
    let (size, stamp, width) = header(model);
    if !is_header(r, 0, model) || record_end(data, model)? != data.len() {
        return Err(invalid("record boundary"));
    }
    let interval = match model {
        Model::Original => u16::from(r.u8(1)?),
        Model::Pro => r.u16_le(4)?,
        Model::Ultra => r.u16_le(8)?,
    };
    if interval == 0 {
        return Err(invalid("zero interval"));
    }
    if model == Model::Ultra
        && (r.u16_le(10)? == 0 || r.u16_le(12)? == 0 || !matches!(r.u16_le(14)?, 1 | 2 | 4))
    {
        return Err(invalid("Ultra recording parameters"));
    }
    let elapsed = options
        .identity
        .device_seconds
        .checked_sub(r.u32_le(stamp)?)
        .ok_or_else(|| invalid("dive timestamp after handshake"))?;
    let start = options
        .host_time
        .checked_sub(jiff::Span::new().seconds(i64::from(elapsed)))
        .map_err(|_| invalid("correlated calendar range"))?;
    let mut dive = Dive::default();
    dive.start = Some(start);
    dive.mode = Some(DiveMode::Gauge);
    dive.device.brand = Some("ReefNet".into());
    dive.device.model = Some(format!(
        "Sensus{}",
        match model {
            Model::Original => "",
            Model::Pro => " Pro",
            Model::Ultra => " Ultra",
        }
    ));
    dive.device.serial = Some(format!("{}", options.identity.serial));
    dive.device.firmware = Some(format!("{}", options.identity.firmware));
    dive.water_density = Some(options.density);
    dive.surface_pressure = Some(Pressure::from_bar(options.surface_pa / 100_000.0));
    let mut cursor = size;
    let mut time = 0u64;
    let mut temperature = None;
    let mut count = 0usize;
    let sample_end = if model == Model::Original {
        data.len()
    } else {
        data.len()
            .checked_sub(width)
            .ok_or_else(|| invalid("footer"))?
    };
    while cursor < sample_end {
        let (pressure, counts_time) = match model {
            Model::Original => {
                let depth = r.u8(cursor)?;
                cursor = cursor.saturating_add(1);
                if count % 6 == 0 {
                    temperature = Some(Temperature::from_fahrenheit(f64::from(r.u8(cursor)?)));
                    cursor = cursor.saturating_add(1);
                }
                ((f64::from(depth) + 20.0) * 101_325.0 / 33.0, true)
            }
            Model::Pro => {
                let word = r.u16_le(cursor)?;
                cursor = cursor.saturating_add(2);
                temperature = Some(Temperature::from_fahrenheit(f64::from(word >> 9)));
                (f64::from(word & 0x01ff) * 101_325.0 / 33.0, true)
            }
            Model::Ultra => {
                temperature = Some(Temperature::from_celsius(
                    f64::from(r.u16_le(cursor)?) / 100.0 - 273.15,
                ));
                let pressure = r.u16_le(cursor.saturating_add(2))?;
                cursor = cursor.saturating_add(4);
                (f64::from(pressure) * 100.0, pressure >= r.u16_le(10)?)
            }
        };
        if counts_time {
            time = time
                .checked_add(u64::from(interval))
                .ok_or_else(|| invalid("sample time overflow"))?;
        }
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(time);
        sample.depth = Some(Depth::from_metres(
            ((pressure - options.surface_pa) / (options.density * 9.80665)).max(0.0),
        ));
        sample.temperature = temperature;
        dive.samples.push(sample);
        count = count.saturating_add(1);
    }
    dive.duration = Some(Duration::from_secs(time));
    Ok(dive)
}
