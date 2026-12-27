use super::{Context, Model, record_length, tail_info};
use crate::bytes::Reader;
use crate::civil::datetime;
use crate::error::invalid;
use crate::{
    Result,
    dive::{Dive, DiveMode, Event, EventKind, GasMix, Salinity, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};
use core::time::Duration;

/// Parses one complete length-prefixed record. Unknown fields stay in the raw record.
/// Negative duration after subtracting surface samples is reported as absent.
///
/// # Errors
/// Rejects malformed lengths, invalid fields and unsupported record versions.
pub fn parse(data: &[u8], context: &Context) -> Result<Dive> {
    let model = context.model;
    let (total, h, _, t) = record_length(data, model)?;
    if total != data.len() || usize::try_from(Reader::new(data).u32_le(0)?).ok() != Some(total) {
        return Err(invalid("record size/count mismatch"));
    }
    let header = data
        .get(total.saturating_sub(h)..)
        .ok_or_else(|| invalid("header"))?;
    let (_, count) = tail_info(data, model)?;
    let mode = t & 3;
    let (_, sample_size, fp) = model.layout(mode);
    let mut dive = Dive::default();
    dive.device.brand = Some("Mares".into());
    dive.device.serial.clone_from(&context.serial);
    dive.mode = Some(match mode {
        1 => DiveMode::Gauge,
        3 => DiveMode::Freedive,
        _ => DiveMode::OpenCircuit,
    });
    dive.start = Some(datetime(
        Reader::new(header)
            .u16_le(fp.saturating_add(8))?
            .saturating_add(1900),
        Reader::new(header)
            .u16_le(fp.saturating_add(6))?
            .saturating_add(1),
        Reader::new(header).u16_le(fp.saturating_add(4))?,
        Reader::new(header).u16_le(fp)?,
        Reader::new(header).u16_le(fp.saturating_add(2))?,
        0,
    )?);
    if mode == 3 && model.smart() || model == Model::SmartApnea {
        return freedive(data, header, model, count, sample_size, dive);
    }
    let shift = if model.smart() { 0 } else { 4 };
    let settings = Reader::new(header).u16_le(12usize.saturating_add(shift))?;
    let interval = match (settings >> 10) & 3 {
        0 => 1,
        1 => 5,
        2 => 10,
        _ => 20,
    };
    dive.salinity = Some(if settings & 16 != 0 {
        Salinity::Fresh
    } else {
        Salinity::Salt
    });
    dive.max_depth = Some(Depth::from_metres(
        f64::from(Reader::new(header).u16_le(shift)?) / 10.0,
    ));
    dive.avg_depth = Some(Depth::from_metres(
        f64::from(Reader::new(header).u16_le(38usize.saturating_add(shift))?) / 10.0,
    ));
    dive.min_temperature = Some(Temperature::from_celsius(
        f64::from(i16::from_le_bytes(
            Reader::new(header).field(66usize.saturating_add(shift))?,
        )) / 10.0,
    ));
    dive.max_temperature = Some(Temperature::from_celsius(
        f64::from(i16::from_le_bytes(
            Reader::new(header).field(68usize.saturating_add(shift))?,
        )) / 10.0,
    ));
    dive.surface_pressure = Some(Pressure::from_bar(
        f64::from(Reader::new(header).u16_le(34usize.saturating_add(shift))?) / 8000.0,
    ));
    let seconds = u64::try_from(count)
        .map_err(|_| invalid("count"))?
        .saturating_mul(interval);
    dive.duration = seconds.checked_sub(180).map(Duration::from_secs);
    parse_gases_tanks(header, model, mode, shift, &mut dive)?;
    // Only modes 0..2 have documented non-Smart profile field semantics.
    if mode == 3 {
        return Ok(dive);
    }
    parse_samples(data, model, count, sample_size, interval, &mut dive)?;
    Ok(dive)
}
fn freedive(
    data: &[u8],
    header: &[u8],
    model: Model,
    count: usize,
    size: usize,
    mut dive: Dive,
) -> Result<Dive> {
    let reader = Reader::new(data);
    let header_reader = Reader::new(header);
    dive.mode = Some(DiveMode::Freedive);
    let apnea = model == Model::SmartApnea;
    let max_offset = if apnea {
        58
    } else if model == Model::SmartAir {
        28
    } else {
        26
    };
    dive.max_depth = Some(Depth::from_metres(
        f64::from(header_reader.u16_le(max_offset)?) / 10.0,
    ));
    let total_seconds = if apnea {
        header_reader.u32_le(36)?
    } else {
        u32::from(header_reader.u16_le(if model == Model::SmartAir { 14 } else { 12 })?)
    };
    dive.duration = Some(Duration::from_secs(u64::from(total_seconds)));
    let rate = if apnea {
        1u64.checked_shl(u32::from((header_reader.u16_le(28)? >> 9) & 3))
            .ok_or_else(|| invalid("apnea rate"))?
    } else {
        1
    };
    let mut cursor = 4usize;
    let mut milliseconds = 0u64;
    let mut duration_sum = 0u32;
    for _ in 0..count {
        let depth = reader.u16_le(cursor)?;
        let seconds = reader.u16_le(cursor.saturating_add(2))?;
        let surface = reader.u16_le(cursor.saturating_add(4))?;
        duration_sum = duration_sum.saturating_add(u32::from(seconds));
        milliseconds = milliseconds.saturating_add(u64::from(surface).saturating_mul(1000));
        cursor = cursor.saturating_add(size);
        if apnea {
            for _ in 0..u64::from(seconds).saturating_mul(rate) {
                let mut sample = Sample::default();
                milliseconds = milliseconds.saturating_add(
                    1000u64
                        .checked_div(rate)
                        .ok_or_else(|| invalid("zero apnea rate"))?,
                );
                sample.time = Duration::from_millis(milliseconds);
                sample.depth = Some(Depth::from_metres(f64::from(reader.u16_le(cursor)?) / 10.0));
                cursor = cursor.saturating_add(2);
                dive.samples.push(sample);
            }
        } else {
            milliseconds = milliseconds.saturating_add(u64::from(seconds).saturating_mul(1000));
            let mut sample = Sample::default();
            sample.time = Duration::from_millis(milliseconds);
            sample.depth = Some(Depth::from_metres(f64::from(depth) / 10.0));
            dive.samples.push(sample);
        }
    }
    if duration_sum != total_seconds {
        return Err(invalid("freedive summary durations disagree with header"));
    }
    if cursor != data.len().saturating_sub(header.len()) {
        return Err(invalid("freedive profile boundary"));
    }
    Ok(dive)
}

fn parse_gases_tanks(
    header: &[u8],
    model: Model,
    mode: u16,
    shift: usize,
    dive: &mut Dive,
) -> Result<()> {
    let header_reader = Reader::new(header);
    if mode == 0 {
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(21.0),
            GasFraction::from_percent(0.0),
            None,
        ));
    }
    if mode == 2 {
        for i in 0usize..3 {
            let offset = 16usize
                .saturating_add(shift)
                .saturating_add(i.saturating_mul(4));
            if header_reader.u8(offset.saturating_add(1))? & 128 != 0 {
                break;
            }
            let oxygen = header_reader.u8(offset)?;
            if oxygen > 100 {
                return Err(invalid("oxygen percentage"));
            }
            dive.gas_mixes.push(GasMix::new(
                GasFraction::from_percent(f64::from(oxygen)),
                GasFraction::from_percent(0.0),
                None,
            ));
        }
    }
    if model.integrated() {
        let tank_offset: usize = if model == Model::QuadAir { 96 } else { 92 };
        for i in 0usize..3 {
            let start = header_reader.u16_le(tank_offset.saturating_add(i.saturating_mul(4)))?;
            let end = header_reader.u16_le(
                tank_offset
                    .saturating_add(i.saturating_mul(4))
                    .saturating_add(2),
            )?;
            if start == 0 && (end == 0 || end == 36000) {
                break;
            }
            let mut tank = Tank::default();
            tank.gas_mix = (i < dive.gas_mixes.len()).then_some(i);
            tank.begin_pressure =
                (start != 0).then_some(Pressure::from_bar(f64::from(start) / 100.0));
            tank.end_pressure =
                (end != 36000 && end != 0).then_some(Pressure::from_bar(f64::from(end) / 100.0));
            dive.tanks.push(tank);
        }
    }
    Ok(())
}

fn parse_samples(
    data: &[u8],
    model: Model,
    count: usize,
    sample_size: usize,
    interval: u64,
    dive: &mut Dive,
) -> Result<()> {
    let reader = Reader::new(data);
    let mut cursor = 4usize;
    let mut previous_gas = None;
    for i in 0..count {
        let depth = reader.u16_le(cursor)?;
        let combined = reader.u16_le(cursor.saturating_add(2))?;
        let gas = usize::from(combined >> 12);
        if !dive.gas_mixes.is_empty() && gas >= dive.gas_mixes.len() {
            return Err(invalid("sample gas outside enabled list"));
        }
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(
            u64::try_from(i.saturating_add(1))
                .map_err(|_| invalid("sample index"))?
                .saturating_mul(interval),
        );
        sample.depth = Some(Depth::from_metres(f64::from(depth) / 10.0));
        sample.temperature = Some(Temperature::from_celsius(
            f64::from(combined & 0xfff) / 10.0,
        ));
        if !dive.gas_mixes.is_empty() && previous_gas != Some(gas) {
            dive.events.push(Event::new(
                sample.time,
                EventKind::GasSwitch { gas_mix: gas },
            ));
            previous_gas = Some(gas);
        }
        cursor = cursor.saturating_add(sample_size);
        if model.integrated() && i.saturating_add(1) % 4 == 0 {
            let pressure = reader.u16_le(cursor)?;
            if gas >= dive.tanks.len() {
                return Err(invalid("pressure tank outside list"));
            }
            sample.pressures.push(TankPressure::new(
                gas,
                Pressure::from_bar(f64::from(pressure) / 100.0),
            ));
            cursor = cursor.saturating_add(8);
        }
        dive.samples.push(sample);
    }
    Ok(())
}
