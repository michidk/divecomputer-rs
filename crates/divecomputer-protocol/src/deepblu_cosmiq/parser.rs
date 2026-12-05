//! Pure decoder for the COSMIQ header and pressure/temperature samples.

use super::{HEADER_SIZE, invalid};
use alloc::string::String;
use core::time::Duration;
use divecomputer_core::{
    Result,
    dive::{DeviceInfo, Dive, DiveMode, GasMix, GasUsage, Sample},
    units::{Depth, GasFraction, Pressure, Temperature},
};

/// Parses a header followed by four-byte samples, using 1025 kg/m³ water density.
/// The date is local device time; no UTC offset or device serial is inferred.
///
/// # Errors
/// Rejects short or misaligned records, unknown modes, invalid dates, zero surface
/// pressure or sample interval, and scuba oxygen percentages outside 1 through 100.
pub fn parse(data: &[u8]) -> Result<Dive> {
    parse_with_density(data, 1025.0)
}

/// Parses a COSMIQ record with an explicit water density in kg/m³.
/// Depth in metres is `(absolute_mbar - surface_mbar) * 100 / (density * 9.80665)`.
/// Empty all-FF samples do not advance time. The first real sample is at one interval.
/// Density is a conversion assumption and is not reported as a device setting.
///
/// # Errors
/// Returns the errors of [`parse`], or rejects a nonpositive/nonfinite density and
/// conversions that produce a nonfinite depth.
pub fn parse_with_density(data: &[u8], density: f64) -> Result<Dive> {
    if !density.is_finite() || density <= 0.0 {
        return Err(invalid("water density must be finite and positive"));
    }
    let header = data
        .get(..HEADER_SIZE)
        .ok_or_else(|| invalid("record shorter than 36-byte header"))?;
    let profile = data
        .get(HEADER_SIZE..)
        .ok_or_else(|| invalid("profile offset"))?;
    if profile.len() % 4 != 0 {
        return Err(invalid("profile has incomplete four-byte sample"));
    }
    let mode = match byte(header, 2)? {
        2 => DiveMode::OpenCircuit,
        3 => DiveMode::Gauge,
        4 => DiveMode::Freedive,
        _ => return Err(invalid("unknown dive mode at offset 2")),
    };
    let surface = word(header, 4)? & 0x1fff;
    if surface == 0 {
        return Err(invalid("zero surface pressure at offset 4"));
    }
    let year = i16::try_from(word(header, 6)?)
        .map_err(|_| invalid("year outside civil range at offset 6"))?;
    let start = jiff::civil::DateTime::new(
        year,
        signed_byte(header, 9)?,
        signed_byte(header, 8)?,
        signed_byte(header, 11)?,
        signed_byte(header, 10)?,
        0,
        0,
    )
    .map_err(|_| invalid("invalid local date/time at offsets 6..12"))?;
    let seconds = u64::from(word(header, 12)?);
    let seconds = if mode == DiveMode::Freedive {
        seconds
    } else {
        seconds
            .checked_mul(60)
            .ok_or_else(|| invalid("dive duration overflow"))?
    };
    let interval = u64::from(byte(header, 26)?);
    if interval == 0 {
        return Err(invalid("zero sample interval at offset 26"));
    }
    let mut device = DeviceInfo::default();
    device.brand = Some(String::from("Deepblu"));
    device.model = Some(String::from("COSMIQ+"));
    let mut dive = Dive::default();
    dive.start = Some(start);
    dive.duration = Some(Duration::from_secs(seconds));
    dive.mode = Some(mode);
    dive.surface_pressure = Some(Pressure::from_millibar(f64::from(surface)));
    dive.max_depth = Some(depth(word(header, 22)?, surface, density)?);
    dive.device = device;
    if mode == DiveMode::OpenCircuit {
        let oxygen = byte(header, 3)?;
        if !(1..=100).contains(&oxygen) {
            return Err(invalid("oxygen percentage outside 1..100 at offset 3"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(0.0),
            Some(GasUsage::OpenCircuit),
        ));
    }
    let mut elapsed = 0u64;
    for sample in profile.chunks_exact(4) {
        if sample.iter().all(|byte| *byte == 0xff) {
            continue;
        }
        elapsed = elapsed
            .checked_add(interval)
            .ok_or_else(|| invalid("sample elapsed time overflow"))?;
        let mut decoded = Sample::default();
        decoded.time = Duration::from_secs(elapsed);
        decoded.temperature = Some(Temperature::from_celsius(
            f64::from(word(sample, 0)?) / 10.0,
        ));
        decoded.depth = Some(depth(word(sample, 2)?, surface, density)?);
        dive.samples.push(decoded);
    }
    Ok(dive)
}

fn byte(data: &[u8], offset: usize) -> Result<u8> {
    data.get(offset)
        .copied()
        .ok_or_else(|| invalid("truncated byte field"))
}

fn signed_byte(data: &[u8], offset: usize) -> Result<i8> {
    i8::try_from(byte(data, offset)?).map_err(|_| invalid("date/time field outside civil range"))
}

fn word(data: &[u8], offset: usize) -> Result<u16> {
    let bytes = data
        .get(offset..)
        .and_then(<[u8]>::first_chunk::<2>)
        .ok_or_else(|| invalid("truncated u16 field"))?;
    Ok(u16::from_le_bytes(*bytes))
}

fn depth(absolute: u16, surface: u16, density: f64) -> Result<Depth> {
    let metres = (f64::from(absolute) - f64::from(surface)) * 100.0 / (density * 9.80665);
    if !metres.is_finite() {
        return Err(invalid("pressure to depth conversion overflow"));
    }
    Ok(Depth::from_metres(metres))
}
