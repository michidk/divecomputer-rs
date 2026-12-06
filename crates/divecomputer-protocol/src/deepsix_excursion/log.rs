use super::invalid;
use alloc::vec::Vec;
use core::time::Duration;
use divecomputer_core::{
    Result,
    bytes::Reader,
    dive::{Deco, DecoModel, Dive, DiveMode, Event, EventKind, GasMix, Sample},
    units::{Depth, GasFraction, Pressure, Temperature},
};
/// Parses legacy tagged records or versioned descriptor-based profiles.
///
/// Unknown descriptor types are skipped using their declared sizes. Legacy unknown tags
/// are errors because they carry no lengths. Deco time fields follow the spec's seconds
/// assumption. No host timezone is used.
/// # Errors
/// Invalid geometry, date, descriptor sizes, gases, sample clocks or truncated records.
pub fn parse(data: &[u8]) -> Result<Dive> {
    let r = Reader::new(data);
    let legacy = r.u8(3)? == 0;
    let header = if legacy { 156 } else { usize::from(r.u8(2)?) };
    if header < if legacy { 156 } else { 129 } {
        return Err(invalid("header size"));
    }
    r.slice(0, header)?;
    let length = usize::try_from(r.u32_le(8)?).map_err(|_| invalid("profile length"))?;
    if header.checked_add(length) != Some(data.len()) {
        return Err(invalid("record length disagrees with profile length"));
    }
    let mut dive = Dive::default();
    dive.start = Some(calendar(r)?);
    dive.mode = Some(match r.u8(4)? {
        0 => DiveMode::OpenCircuit,
        1 => DiveMode::Gauge,
        2 => DiveMode::Freedive,
        3 => DiveMode::ClosedCircuit,
        _ => return Err(invalid("dive mode")),
    });
    let firmware = r.slice(if legacy { 0x30 } else { 0x23 }, 6)?;
    let old_bug = firmware == b"D01-4C";
    dive.utc_offset = if legacy {
        if firmware.get(4..6).is_some_and(|v| v >= b"5B") {
            Some(
                i32::from(r.u8(0x12)?)
                    .saturating_sub(12)
                    .saturating_mul(3600),
            )
        } else {
            None
        }
    } else {
        Some(i32::from(i8::from_ne_bytes([r.u8(0x12)?])).saturating_mul(900))
    };
    let density = if legacy {
        1024.0
    } else {
        1000.0 + 10.0 * f64::from(r.u8(7)?)
    };
    let surface = if legacy {
        f64::from(r.u32_le(0x38)?)
    } else {
        f64::from(r.u16_le(0x2d)?)
    };
    dive.water_density = Some(density);
    dive.surface_pressure = Some(Pressure::from_millibar(surface));
    let depth = |pressure: u16| {
        Depth::from_metres((f64::from(pressure) - surface) * 100.0 / (density * 9.80665))
    };
    dive.duration = Some(Duration::from_secs(u64::from(r.u32_le(if legacy {
        0x14
    } else {
        0x13
    })?)));
    dive.max_depth = Some(depth(r.u16_le(if legacy { 0x1c } else { 0x1d })?));
    dive.min_temperature = Some(Temperature::from_celsius(
        f64::from(r.u16_le(if legacy { 0x20 } else { 0x1f })?) / 10.0,
    ));
    let interval = if legacy {
        u64::from(r.u32_le(0x18)?)
    } else {
        u64::from(r.u8(5)?)
    };
    if interval == 0 {
        return Err(invalid("zero sample interval"));
    }
    if !legacy {
        dive.avg_depth = Some(depth(r.u16_le(0x21)?));
        let low = r.u8(0x7f)?;
        let high = r.u8(0x80)?;
        if low > high || high > 100 {
            return Err(invalid("gradient factors"));
        }
        dive.deco_model = Some(DecoModel::Buhlmann {
            gf_low: low,
            gf_high: high,
        });
    }
    let profile = r.slice(header, length)?;
    if legacy {
        decode_legacy(profile, &mut dive, interval, old_bug, depth)?;
    } else {
        decode_descriptors(profile, &mut dive, interval, depth)?;
    }
    Ok(dive)
}
#[derive(Clone, Copy)]
struct Descriptor {
    kind: u8,
    size: usize,
    divisor: u8,
}
fn decode_descriptors(
    profile: &[u8],
    dive: &mut Dive,
    interval: u64,
    depth: impl Fn(u16) -> Depth,
) -> Result<()> {
    let r = Reader::new(profile);
    let Tables {
        samples,
        events,
        mut cursor,
    } = tables(r)?;
    let mut state = SampleClock {
        sample_count: 0,
        elapsed: 0,
        setpoint: None,
    };
    while cursor < profile.len() {
        state.sample_count = state
            .sample_count
            .checked_add(1)
            .ok_or_else(|| invalid("sample count overflow"))?;
        state.elapsed = state
            .elapsed
            .checked_add(interval)
            .ok_or_else(|| invalid("sample clock overflow"))?;
        let mut sample = Sample::default();
        sample.depth = Some(depth(r.u16_le(cursor)?));
        let block = usize::from(r.u8(cursor.saturating_add(2))?);
        cursor = cursor
            .checked_add(3)
            .ok_or_else(|| invalid("sample cursor"))?;
        let event_end = cursor
            .checked_add(block)
            .ok_or_else(|| invalid("event block overflow"))?;
        r.slice(cursor, block)?;
        decode_events(r.slice(cursor, block)?, dive, &events, &mut state)?;
        cursor = event_end;
        sample.time = Duration::from_secs(state.elapsed);
        sample.setpoint = state.setpoint;
        for descriptor in &samples {
            if descriptor.divisor != 0
                && state
                    .sample_count
                    .checked_rem(u64::from(descriptor.divisor))
                    == Some(0)
            {
                let payload = Reader::new(r.slice(cursor, descriptor.size)?);
                cursor = cursor
                    .checked_add(descriptor.size)
                    .ok_or_else(|| invalid("sample field cursor"))?;
                match descriptor.kind {
                    0 => {
                        sample.temperature = Some(Temperature::from_celsius(
                            f64::from(payload.u16_le(0)?) / 10.0,
                        ));
                    }
                    1 => {
                        let flags = payload.u8(0)?;
                        let time = Duration::from_secs(u64::from(payload.u16_le(1)?));
                        sample.deco = Some(if flags & 2 != 0 {
                            sample.time_to_surface = Some(time);
                            Deco::Stop {
                                depth: depth(payload.u16_le(3)?),
                                time: Some(Duration::from_secs(u64::from(payload.u16_le(5)?))),
                            }
                        } else {
                            Deco::Ndl { time }
                        });
                    }
                    2 => sample.cns = Some(f64::from(payload.u16_le(0)?) / 100.0),
                    _ => {}
                }
            }
        }
        dive.samples.push(sample);
    }
    Ok(())
}

fn calendar(r: Reader<'_>) -> Result<jiff::civil::DateTime> {
    let start = jiff::civil::DateTime::new(
        2000i16.saturating_add(i16::from(r.u8(12)?)),
        i8::try_from(r.u8(13)?).map_err(|_| invalid("month"))?,
        i8::try_from(r.u8(14)?).map_err(|_| invalid("day"))?,
        i8::try_from(r.u8(15)?).map_err(|_| invalid("hour"))?,
        i8::try_from(r.u8(16)?).map_err(|_| invalid("minute"))?,
        i8::try_from(r.u8(17)?).map_err(|_| invalid("second"))?,
        0,
    )
    .map_err(|_| invalid("calendar"))?;
    Ok(start)
}

fn decode_legacy(
    profile: &[u8],
    dive: &mut Dive,
    interval: u64,
    old_bug: bool,
    depth: impl Fn(u16) -> Depth,
) -> Result<()> {
    let mut offset = 0usize;
    let mut elapsed = 0u64;
    while offset < profile.len() {
        let rr = Reader::new(
            profile
                .get(offset..)
                .ok_or_else(|| invalid("legacy profile offset"))?,
        );
        let kind = rr.u8(0)?;
        let size = match kind {
            1 | 4 => 8,
            2 if old_bug && rr.u16_le(4)? > 1300 => 8,
            2 | 3 | 5 => 6,
            _ => return Err(invalid("legacy sample tag")),
        };
        rr.slice(0, size)?;
        match kind {
            2 => {
                elapsed = elapsed
                    .checked_add(interval)
                    .ok_or_else(|| invalid("sample clock overflow"))?;
                let mut sample = Sample::default();
                sample.time = Duration::from_secs(elapsed);
                sample.depth = Some(depth(rr.u16_le(2)?));
                let temperature = rr.u16_le(4)?;
                if !old_bug || temperature >= 10 {
                    sample.temperature =
                        Some(Temperature::from_celsius(f64::from(temperature) / 10.0));
                }
                dive.samples.push(sample);
            }
            5 => {
                if let Some(sample) = dive.samples.last_mut() {
                    sample.cns = Some(f64::from(rr.u16_le(4)?));
                }
            }
            1 => dive.events.push(Event::new(
                Duration::from_secs(elapsed),
                EventKind::Vendor {
                    code: 1,
                    value: u32::from(rr.u16_le(6)?),
                },
            )),
            _ => {}
        }
        offset = offset
            .checked_add(size)
            .ok_or_else(|| invalid("legacy offset overflow"))?;
    }
    Ok(())
}

struct Tables {
    samples: Vec<Descriptor>,
    events: Vec<Descriptor>,
    cursor: usize,
}
fn tables(r: Reader<'_>) -> Result<Tables> {
    let count = r.u8(0)?;
    if count > 7 {
        return Err(invalid("sample descriptor count"));
    }
    let mut cursor = 1usize;
    let mut samples = Vec::new();
    let mut events = Vec::new();
    for _ in 0..count {
        let kind = r.u8(cursor)?;
        let size = usize::from(r.u8(cursor.saturating_add(1))?);
        let divisor = r.u8(cursor.saturating_add(2))?;
        if size == 0 || samples.iter().any(|d: &Descriptor| d.kind == kind) {
            return Err(invalid("zero/duplicate sample descriptor"));
        }
        let expected = match kind {
            0 | 2 => Some(2),
            1 => Some(7),
            _ => None,
        };
        if expected.is_some_and(|n| n != size) {
            return Err(invalid("known sample descriptor size"));
        }
        samples.push(Descriptor {
            kind,
            size,
            divisor,
        });
        cursor = cursor
            .checked_add(3)
            .ok_or_else(|| invalid("descriptor cursor"))?;
    }
    let count = r.u8(cursor)?;
    cursor = cursor.saturating_add(1);
    if count > 7 {
        return Err(invalid("event descriptor count"));
    }
    for _ in 0..count {
        let kind = r.u8(cursor)?;
        let size = usize::from(r.u8(cursor.saturating_add(1))?);
        if size == 0 || events.iter().any(|d: &Descriptor| d.kind == kind) {
            return Err(invalid("zero/duplicate event descriptor"));
        }
        if match kind {
            7 => size != 3,
            8 => size != 1,
            9 => size != 2 && size != 4,
            10 => size != 6,
            _ => false,
        } {
            return Err(invalid("known event descriptor size"));
        }
        events.push(Descriptor {
            kind,
            size,
            divisor: 0,
        });
        cursor = cursor
            .checked_add(2)
            .ok_or_else(|| invalid("descriptor cursor"))?;
    }
    Ok(Tables {
        samples,
        events,
        cursor,
    })
}

struct SampleClock {
    sample_count: u64,
    elapsed: u64,
    setpoint: Option<Pressure>,
}
fn decode_events(
    block: &[u8],
    dive: &mut Dive,
    events: &[Descriptor],
    state: &mut SampleClock,
) -> Result<()> {
    if !block.is_empty() {
        let event_reader = Reader::new(block);
        let mask = event_reader.u16_le(0)?;
        let mut at = 2usize;
        for descriptor in events {
            if u16::checked_shl(1, u32::from(descriptor.kind)).is_some_and(|bit| mask & bit != 0) {
                let payload = Reader::new(event_reader.slice(at, descriptor.size)?);
                at = at
                    .checked_add(descriptor.size)
                    .ok_or_else(|| invalid("event cursor"))?;
                match descriptor.kind {
                    7 => {
                        let oxygen = payload.u8(1)?;
                        let helium = payload.u8(2)?;
                        if u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
                            return Err(invalid("event gas composition"));
                        }
                        let index = if let Some(index) = dive.gas_mixes.iter().position(|gas| {
                            (gas.oxygen.percent() - f64::from(oxygen)).abs() < f64::EPSILON
                                && (gas.helium.percent() - f64::from(helium)).abs() < f64::EPSILON
                        }) {
                            index
                        } else {
                            dive.gas_mixes.push(GasMix::new(
                                GasFraction::from_percent(f64::from(oxygen)),
                                GasFraction::from_percent(f64::from(helium)),
                                None,
                            ));
                            dive.gas_mixes.len().saturating_sub(1)
                        };
                        dive.events.push(Event::new(
                            Duration::from_secs(state.elapsed),
                            EventKind::GasSwitch { gas_mix: index },
                        ));
                    }
                    8 => dive.events.push(Event::new(
                        Duration::from_secs(state.elapsed),
                        EventKind::Vendor {
                            code: 8,
                            value: u32::from(payload.u8(0)?),
                        },
                    )),
                    9 if descriptor.size == 2 => {
                        state.setpoint = Some(Pressure::from_bar(f64::from(payload.u8(0)?) / 10.0));
                    }
                    10 => {
                        state.sample_count = state
                            .sample_count
                            .checked_add(u64::from(payload.u16_le(0)?))
                            .ok_or_else(|| invalid("missed sample count"))?;
                        let timestamp = u64::from(payload.u32_le(2)?);
                        if timestamp < state.elapsed {
                            return Err(invalid("missed sample clock goes backwards"));
                        }
                        state.elapsed = timestamp;
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
