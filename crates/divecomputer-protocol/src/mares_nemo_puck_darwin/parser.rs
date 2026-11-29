use super::{Context, Variant, trailer};
use crate::mares_iconhd::wire::{byte, date, field, invalid, word};
use core::time::Duration;
use divecomputer_core::{
    Result,
    dive::{Dive, DiveMode, Event, EventKind, GasMix, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};
/// Parses a N/P length-prefixed record (optionally appended freedive depths), or
/// a Darwin entry followed by its profile. Ambiguous water flags and serial stay raw.
///
/// # Errors
/// Rejects malformed lengths, invalid fields and unsupported record versions.
pub fn parse(data: &[u8], context: Context) -> Result<Dive> {
    let mut dive = Dive::default();
    dive.device.brand = Some("Mares".into());
    if context.variant.darwin() {
        return darwin(data, context, dive);
    }
    let length = usize::from(word(data, 0)?);
    let record = data
        .get(..length)
        .ok_or_else(|| invalid("truncated record"))?;
    let trailer = trailer(record, context.model);
    let q = length
        .checked_sub(trailer)
        .ok_or_else(|| invalid("trailer length"))?;
    if q < 28 {
        return Err(invalid("header too short"));
    }
    let mode = byte(record, q.saturating_sub(1))?;
    let count = usize::from(word(record, q.saturating_sub(3))?);
    let free = mode == context.freedive();
    dive.mode = Some(if free {
        DiveMode::Freedive
    } else if mode == 0 || mode == 1 {
        DiveMode::OpenCircuit
    } else if mode <= 3 {
        DiveMode::Gauge
    } else {
        return Err(invalid("unknown N/P mode"));
    });
    dive.start = Some(date(
        u16::from(byte(record, q.saturating_sub(8))?).saturating_add(2000),
        u16::from(byte(record, q.saturating_sub(7))?),
        u16::from(byte(record, q.saturating_sub(6))?),
        u16::from(byte(record, q.saturating_sub(5))?),
        u16::from(byte(record, q.saturating_sub(4))?),
    )?);
    dive.max_depth = Some(Depth::from_metres(
        f64::from(word(record, q.saturating_sub(10))?) / 10.0,
    ));
    dive.min_temperature = Some(Temperature::from_celsius(f64::from(i8::from_le_bytes([
        byte(record, q.saturating_sub(11))?,
    ]))));
    let sample_size = if free {
        6usize
    } else if trailer == 7 {
        3
    } else if trailer == 12 {
        5
    } else {
        2
    };
    let header_size = if free { 28usize } else { 53 };
    if length
        != 2usize
            .saturating_add(count.saturating_mul(sample_size))
            .saturating_add(header_size)
            .saturating_add(trailer)
    {
        return Err(invalid("N/P sample count disagrees with record length"));
    }
    if free {
        return freedive(data, length, count, context, dive);
    }
    if data.len() != length {
        return Err(invalid("unexpected appended scuba data"));
    }
    parse_scuba(record, q, mode, trailer, count, sample_size, &mut dive)?;
    Ok(dive)
}
fn freedive(
    data: &[u8],
    length: usize,
    count: usize,
    context: Context,
    mut dive: Dive,
) -> Result<Dive> {
    let mut elapsed = 0u64;
    let mut total = 0u64;
    let mut profile_cursor = length;
    let interval = if context.model == 18 { 1u64 } else { 4 };
    let detailed = data.len() > length;
    for i in 0..count {
        let offset = 2usize.saturating_add(i.saturating_mul(6));
        let depth = word(data, offset)?;
        let seconds = u64::from(byte(data, offset.saturating_add(2))?)
            .saturating_add(u64::from(byte(data, offset.saturating_add(3))?).saturating_mul(60));
        let surface = u64::from(byte(data, offset.saturating_add(4))?)
            .saturating_add(u64::from(byte(data, offset.saturating_add(5))?).saturating_mul(60));
        elapsed = elapsed.saturating_add(surface);
        total = total.saturating_add(seconds);
        if detailed {
            let samples = seconds.div_ceil(interval);
            for index in 0..samples {
                let raw = word(data, profile_cursor)?;
                profile_cursor = profile_cursor.saturating_add(2);
                let step = seconds
                    .saturating_sub(index.saturating_mul(interval))
                    .min(interval);
                elapsed = elapsed.saturating_add(step);
                let mut sample = Sample::default();
                sample.time = Duration::from_secs(elapsed);
                sample.depth = Some(Depth::from_metres(f64::from(raw) / 10.0));
                if index.saturating_add(1) == samples && raw != 0 {
                    return Err(invalid("freedive missing zero terminator"));
                }
                if index.saturating_add(1) < samples && raw == 0 {
                    return Err(invalid("freedive early zero terminator"));
                }
                dive.samples.push(sample);
            }
        } else {
            elapsed = elapsed.saturating_add(seconds);
            let mut sample = Sample::default();
            sample.time = Duration::from_secs(elapsed);
            sample.depth = Some(Depth::from_metres(f64::from(depth) / 10.0));
            dive.samples.push(sample);
        }
    }
    if profile_cursor != data.len() {
        return Err(invalid("freedive profile length"));
    }
    dive.duration = Some(Duration::from_secs(total));
    Ok(dive)
}
fn darwin(data: &[u8], context: Context, mut dive: Dive) -> Result<Dive> {
    let air = context.variant == Variant::DarwinAir;
    let header = if air { 60usize } else { 52 };
    let size = if air { 3usize } else { 2 };
    let count = usize::from(u16::from_be_bytes(field(data, 6)?));
    if data.len() != header.saturating_add(count.saturating_mul(size)) {
        return Err(invalid("Darwin profile length/count"));
    }
    dive.start = Some(date(
        u16::from_be_bytes(field(data, 0)?),
        u16::from(byte(data, 2)?),
        u16::from(byte(data, 3)?),
        u16::from(byte(data, 4)?),
        u16::from(byte(data, 5)?),
    )?);
    dive.max_depth = Some(Depth::from_metres(
        f64::from(u16::from_be_bytes(field(data, 8)?)) / 10.0,
    ));
    dive.min_temperature = Some(Temperature::from_celsius(f64::from(i8::from_le_bytes([
        byte(data, 10)?,
    ]))));
    let mode = byte(data, 12)? & 3;
    dive.mode = Some(match mode {
        0 | 2 => DiveMode::OpenCircuit,
        1 => DiveMode::Gauge,
        _ => return Err(invalid("Darwin mode")),
    });
    if mode != 1 {
        let oxygen = if mode == 0 { 21 } else { byte(data, 14)? };
        if oxygen > 100 {
            return Err(invalid("Darwin oxygen"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(0.0),
            None,
        ));
    }
    let mut pressure = 0u16;
    if air {
        pressure = u16::from_be_bytes(field(data, 23)?);
        let mut tank = Tank::default();
        tank.begin_pressure = Some(Pressure::from_bar(f64::from(pressure)));
        tank.end_pressure = Some(Pressure::from_bar(f64::from(u16::from_be_bytes(field(
            data, 25,
        )?))));
        tank.gas_mix = (!dive.gas_mixes.is_empty()).then_some(0);
        dive.tanks.push(tank);
    }
    for i in 0..count {
        let offset = header.saturating_add(i.saturating_mul(size));
        let raw = word(data, offset)?;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(
            u64::try_from(i.saturating_add(1))
                .map_err(|_| invalid("Darwin sample index"))?
                .saturating_mul(20),
        );
        sample.depth = Some(Depth::from_metres(f64::from(raw & 0x7ff) / 10.0));
        if air && i % 3 == 0 {
            pressure = pressure
                .checked_sub(u16::from(byte(data, offset.saturating_add(2))?))
                .ok_or_else(|| invalid("Darwin pressure underflow"))?;
            sample.pressures.push(TankPressure::new(
                0,
                Pressure::from_bar(f64::from(pressure)),
            ));
        }
        if raw & 0xf800 != 0 {
            dive.events.push(Event::new(
                sample.time,
                EventKind::Vendor {
                    code: u32::from(raw & 0xf800),
                    value: 0,
                },
            ));
        }
        dive.samples.push(sample);
    }
    dive.duration = Some(Duration::from_secs(
        u64::try_from(count)
            .map_err(|_| invalid("Darwin count"))?
            .saturating_mul(20),
    ));
    Ok(dive)
}

fn parse_scuba(
    record: &[u8],
    q: usize,
    mode: u8,
    trailer: usize,
    count: usize,
    sample_size: usize,
    dive: &mut Dive,
) -> Result<()> {
    if mode <= 1 {
        let oxygen = if mode == 0 {
            21
        } else {
            byte(record, q.saturating_sub(43))?
        };
        if oxygen > 100 {
            return Err(invalid("oxygen percentage"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(0.0),
            None,
        ));
    }
    if trailer != 0 {
        let (start, end) = if trailer == 7 {
            (
                f64::from(word(record, q)?),
                f64::from(word(record, q.saturating_add(2))?),
            )
        } else {
            (
                f64::from(word(record, q.saturating_add(4))?) / 100.0,
                f64::from(word(record, q.saturating_add(6))?) / 100.0,
            )
        };
        let mut tank = Tank::default();
        tank.begin_pressure = Some(Pressure::from_bar(start));
        tank.end_pressure = Some(Pressure::from_bar(end));
        tank.gas_mix = (!dive.gas_mixes.is_empty()).then_some(0);
        dive.tanks.push(tank);
    }
    for i in 0..count {
        let offset = 2usize.saturating_add(i.saturating_mul(sample_size));
        let packed = word(record, offset)?;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(
            u64::try_from(i.saturating_add(1))
                .map_err(|_| invalid("sample number"))?
                .saturating_mul(20),
        );
        sample.depth = Some(Depth::from_metres(f64::from(packed & 0x7ff) / 10.0));
        if packed & 0xf000 != 0 {
            dive.events.push(Event::new(
                sample.time,
                EventKind::Vendor {
                    code: u32::from(packed & 0xf000),
                    value: 0,
                },
            ));
        }
        if trailer == 7 {
            sample.pressures.push(TankPressure::new(
                0,
                Pressure::from_bar(f64::from(byte(record, offset.saturating_add(2))?)),
            ));
        }
        // Nemo Air's conflicting pressure-drop interpretations remain raw.
        dive.samples.push(sample);
    }
    dive.duration = Some(Duration::from_secs(
        u64::try_from(count)
            .map_err(|_| invalid("sample count"))?
            .saturating_mul(20),
    ));
    Ok(())
}
