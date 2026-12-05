use super::Model;
use crate::pelagic_veo250::common::{bcd, byte, date, deco, invalid, word};
use alloc::{format, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Result,
    dive::{Dive, GasMix, Sample, Tank},
    units::{Depth, GasFraction, Pressure, Temperature},
};
/// Parses VT Pro or 500 AI logbook entry plus profile.
///
/// Depth-based samples are distributed evenly over their recorded minute.
/// Samples beyond a fixed interval's minute capacity are ignored as specified.
/// # Errors
/// Truncated records, impossible dates/gases, invalid BCD and nonconsecutive timestamps.
pub fn parse(data: &[u8], model: Model) -> Result<Dive> {
    let end = data
        .len()
        .checked_sub(16)
        .filter(|&end| end >= 40 && end.saturating_sub(40) % 8 == 0)
        .ok_or_else(|| invalid("VT record geometry"))?;
    let footer = data.get(end..).ok_or_else(|| invalid("VT footer"))?;
    let ai = model == Model::Ai500;
    let mut dive = Dive::default();
    dive.start = Some(decode_date(data, ai)?);
    dive.device.model = Some(format!("Pelagic {:04X}", model.code()));
    dive.max_depth = Some(Depth::from_feet(f64::from(if ai {
        u16::from(byte(footer, 1)?)
    } else {
        word(footer, 0)? & 0x1ff
    })));
    let oxygen = if ai {
        (word(footer, 2)? & 0x0ff0) >> 4
    } else {
        u16::from(byte(footer, 3)?)
    };
    let oxygen = if oxygen == 0 { 21 } else { oxygen };
    if oxygen > 100 {
        return Err(invalid("VT oxygen"));
    }
    dive.gas_mixes.push(GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(0.0),
        None,
    ));
    let start = (word(data, 0x26)? & 0x0fff).saturating_mul(2);
    let finish = (word(footer, 5)? & 0x0fff).saturating_mul(2);
    if start != 0 || finish != 0 {
        let mut tank = Tank::default();
        tank.gas_mix = Some(0);
        tank.begin_pressure = Some(Pressure::from_psi(f64::from(start)));
        tank.end_pressure = Some(Pressure::from_psi(f64::from(finish)));
        dive.tanks.push(tank);
    }
    let index = (byte(data, 0x27)? >> 4) & if ai { 15 } else { 7 };
    let interval = if ai {
        match index {
            3 => Some(2),
            4 => Some(5),
            5 => Some(10),
            6 => Some(15),
            7 => Some(20),
            8 => Some(25),
            9 => Some(30),
            _ => None,
        }
    } else {
        match index {
            0 => Some(2),
            1 => Some(15),
            2 => Some(30),
            3 => Some(60),
            _ => None,
        }
    };
    let profile = data.get(40..end).ok_or_else(|| invalid("VT samples"))?;
    let elapsed = decode_samples(profile, ai, interval, &mut dive)?;
    dive.duration = Some(Duration::from_secs(elapsed));
    Ok(dive)
}

fn decode_date(data: &[u8], ai: bool) -> Result<jiff::civil::DateTime> {
    let (year, month, day, hour, pm) = if ai {
        (
            1999i16.saturating_add(i16::from(byte(data, 2)? & 15)),
            byte(data, 3)? >> 4,
            (byte(data, 2)? >> 4) | ((byte(data, 3)? & 2) << 3),
            bcd(byte(data, 1)? & 15)?.saturating_add(10u8.saturating_mul(byte(data, 3)? & 1)),
            byte(data, 3)? & 8 != 0,
        )
    } else {
        (
            2000i16.saturating_add(i16::from(bcd(
                ((byte(data, 0x23)? & 0xc0) >> 2).saturating_add(byte(data, 0x22)? >> 4)
            )?)),
            byte(data, 4)? >> 4,
            bcd(byte(data, 3)? & 0x7f)?,
            bcd(byte(data, 1)? & 0x7f)?,
            byte(data, 1)? & 0x80 != 0,
        )
    };
    if !(1..=12).contains(&hour) {
        return Err(invalid("VT 12-hour clock"));
    }
    date(
        year,
        month,
        day,
        (hour % 12).saturating_add(if pm { 12 } else { 0 }),
        bcd(byte(data, 0)?)?,
    )
}

fn decode_samples(profile: &[u8], ai: bool, interval: Option<u64>, dive: &mut Dive) -> Result<u64> {
    let mut groups: Vec<(u64, Vec<&[u8]>)> = Vec::new();
    for raw in profile.chunks_exact(8) {
        if raw.iter().all(|&b| b == 0) || raw.iter().all(|&b| b == 0xff) {
            continue;
        }
        let minute = bcd(byte(raw, 0)?)?;
        if minute >= 60 {
            return Err(invalid("VT sample minute"));
        }
        let stamp = u64::from(bcd(byte(raw, 1)? & 15)?)
            .saturating_mul(60)
            .saturating_add(u64::from(minute));
        if let Some((previous, samples)) = groups.last_mut() {
            if stamp == *previous {
                samples.push(raw);
                continue;
            }
            if stamp != previous.saturating_add(1) {
                return Err(invalid("VT sample timestamp jump"));
            }
        }
        groups.push((stamp, alloc::vec![raw]));
    }
    let mut elapsed = 0;
    for (minute, samples) in groups {
        let count = u64::try_from(samples.len()).map_err(|_| invalid("VT sample count"))?;
        for (index, raw) in samples.iter().enumerate() {
            let position = u64::try_from(index)
                .map_err(|_| invalid("VT sample position"))?
                .saturating_add(1);
            let fraction = if let Some(interval) = interval {
                if position
                    > 60u64
                        .checked_div(interval)
                        .ok_or_else(|| invalid("zero sample interval"))?
                {
                    continue;
                }
                position.saturating_mul(interval)
            } else {
                position
                    .saturating_mul(60)
                    .saturating_add(count / 2)
                    .checked_div(count)
                    .ok_or_else(|| invalid("VT empty minute"))?
            };
            elapsed = minute.saturating_mul(60).saturating_add(fraction);
            let mut sample = Sample::default();
            sample.time = Duration::from_secs(elapsed);
            let depth = if ai {
                (word(raw, 2)? & 0x0ff0) >> 4
            } else {
                u16::from(byte(raw, 3)?)
            };
            sample.depth = Some(Depth::from_feet(f64::from(depth)));
            let temperature = if ai {
                (word(raw, 6)? & 0x0ff0) >> 4
            } else {
                u16::from(byte(raw, 6)?)
            };
            sample.temperature = Some(Temperature::from_fahrenheit(f64::from(temperature)));
            if !ai {
                sample.deco = Some(deco(
                    (byte(raw, 5)? >> 4).saturating_mul(10),
                    word(raw, 4)? & 0x0fff,
                ));
            }
            dive.samples.push(sample);
        }
    }
    Ok(elapsed)
}
