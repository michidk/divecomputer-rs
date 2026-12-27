use super::Model;
use crate::bytes::Reader;
use crate::civil::datetime;
use crate::error::invalid;
use crate::protocol::pelagic_veo250::common::deco;
use crate::{
    Result,
    dive::{DecoModel, Dive, DiveMode, Event, EventKind, GasMix, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};
use alloc::format;
use core::time::Duration;
/// Parses i330R / DSX logbook entry plus profile with the documented fixed sample sizes.
///
/// DSX helium follows the profile-relative variant documented in the specification.
/// Water salinity is left absent because the water flag polarity is disputed.
/// i330R freedives use four-byte depth samples at one-second intervals.
/// # Errors
/// Truncated/misaligned data, unknown mode, invalid calendar,
/// zero interval, invalid gases, gas indices, or gradient factors.
pub fn parse(data: &[u8], model: Model) -> Result<Dive> {
    let reader = Reader::new(data);
    let dsx = model == Model::Dsx;
    let mode = reader.u8(if dsx { 45 } else { 2 })?;
    let freedive = !dsx && mode == 2;
    let (entry, header, footer_size, sample_size) = if dsx {
        (512usize, 768usize, 64usize, 32usize)
    } else {
        (64, 144, 48, if freedive { 4 } else { 16 })
    };
    let end = data
        .len()
        .checked_sub(footer_size)
        .filter(|&end| {
            end >= header && end.saturating_sub(header).checked_rem(sample_size) == Some(0)
        })
        .ok_or_else(|| invalid("i330R record geometry"))?;
    let footer = data.get(end..).ok_or_else(|| invalid("i330R footer"))?;
    let mut dive = Dive::default();
    dive.mode = Some(if dsx {
        match mode {
            0 => DiveMode::ClosedCircuit,
            1 | 2 => DiveMode::OpenCircuit,
            3 | 4 => DiveMode::Gauge,
            _ => return Err(invalid("DSX dive mode")),
        }
    } else {
        match mode {
            0 => DiveMode::OpenCircuit,
            1 => DiveMode::Gauge,
            2 => DiveMode::Freedive,
            _ => return Err(invalid("i330R dive mode")),
        }
    });
    dive.start = Some(datetime(
        2000i16.saturating_add(i16::from(reader.u8(7)?)),
        reader.u8(6)?,
        reader.u8(5)?,
        reader.u8(3)?,
        reader.u8(4)?,
        0,
    )?);
    dive.device.model = Some(format!("Pelagic {:04X}", model.code()));
    dive.max_depth = Some(Depth::from_feet(
        f64::from(Reader::new(footer).u16_le(10)?) / 10.0,
    ));
    dive.avg_depth = Some(Depth::from_feet(
        f64::from(Reader::new(footer).u16_le(12)?) / 10.0,
    ));
    let interval = if freedive {
        1
    } else {
        reader.u8(entry.saturating_add(0x24))?
    };
    if interval == 0 {
        return Err(invalid("i330R zero sample interval"));
    }
    let gas_count = if dsx {
        if mode <= 2 { 6 } else { 0 }
    } else {
        3
    };
    if !freedive {
        decode_gases(data, entry, mode, dsx, footer, &mut dive)?;
    }
    let profile = data
        .get(header..end)
        .ok_or_else(|| invalid("i330R sample range"))?;
    let elapsed = if freedive {
        decode_freedive_samples(profile, &mut dive)?
    } else {
        decode_samples(profile, sample_size, interval, dsx, gas_count, &mut dive)?
    };
    if dive.duration.is_none() {
        dive.duration = Some(Duration::from_secs(elapsed));
    }
    Ok(dive)
}

fn decode_gases(
    data: &[u8],
    entry: usize,
    mode: u8,
    dsx: bool,
    footer: &[u8],
    dive: &mut Dive,
) -> Result<()> {
    let reader = Reader::new(data);
    let footer_reader = Reader::new(footer);
    let gas_count = if dsx {
        if mode <= 2 { 6 } else { 0 }
    } else {
        3
    };
    for index in 0..gas_count {
        let offset = if dsx {
            entry
                .saturating_add(0x89)
                .saturating_add(16usize.saturating_mul(usize::from(mode)))
                .saturating_add(index)
        } else {
            entry.saturating_add(0x10).saturating_add(index)
        };
        let oxygen = match reader.u8(offset)? {
            0 => 21,
            20 if !dsx => 21,
            n => n,
        };
        let helium = if dsx {
            reader.u8(entry
                .saturating_add(0xb9)
                .saturating_add(16usize.saturating_mul(usize::from(mode)))
                .saturating_add(index))?
        } else {
            0
        };
        if oxygen > 100 || helium > 100 || u16::from(oxygen).saturating_add(u16::from(helium)) > 100
        {
            return Err(invalid("i330R gas composition"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(f64::from(helium)),
            None,
        ));
    }
    if dsx {
        let low = reader.u8(entry.saturating_add(0x70))?;
        let high = reader.u8(entry.saturating_add(0x71))?;
        if low > 100 || high > 100 || low > high {
            return Err(invalid("DSX gradient factors"));
        }
        dive.deco_model = Some(DecoModel::Buhlmann {
            gf_low: low,
            gf_high: high,
        });
        dive.duration = Some(Duration::from_secs(u64::from(footer_reader.u16_le(8)?)));
        dive.min_temperature = Some(Temperature::from_fahrenheit(
            f64::from(footer_reader.u16_le(16)?) / 10.0,
        ));
        dive.max_temperature = Some(Temperature::from_fahrenheit(
            f64::from(footer_reader.u16_le(18)?) / 10.0,
        ));
    }
    Ok(())
}

fn decode_samples(
    profile: &[u8],
    sample_size: usize,
    interval: u8,
    dsx: bool,
    gas_count: usize,
    dive: &mut Dive,
) -> Result<u64> {
    let mut elapsed = 0u64;
    let mut active = None;
    for raw in profile.chunks_exact(sample_size) {
        if raw.iter().all(|&b| b == 0) || raw.iter().all(|&b| b == 255) {
            continue;
        }
        elapsed = elapsed
            .checked_add(u64::from(interval))
            .ok_or_else(|| invalid("i330R elapsed time overflow"))?;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(elapsed);
        sample.depth = Some(Depth::from_feet(
            f64::from(Reader::new(raw).u16_le(2)?) / 10.0,
        ));
        sample.temperature = Some(Temperature::from_fahrenheit(
            f64::from(Reader::new(raw).u16_le(10)?) / 10.0,
        ));
        let stop = Reader::new(raw).u8(8)?;
        sample.deco = Some(deco(
            stop,
            Reader::new(raw).u16_le(if stop == 0 { 4 } else { 6 })?,
        ));
        sample.ppo2 = Some(Pressure::from_bar(
            if dsx {
                f64::from(Reader::new(raw).u16_le(12)?)
            } else {
                f64::from(Reader::new(raw).u8(9)?)
            } / 100.0,
        ));
        if dsx {
            sample.cns = Some(f64::from(Reader::new(raw).u8(16)?));
            sample.time_to_surface = Some(Duration::from_secs(
                u64::from(Reader::new(raw).u8(19)?).saturating_mul(60),
            ));
            let gas = Reader::new(raw).u8(0)? >> 4;
            let pressure = Reader::new(raw).u16_le(14)?;
            if gas != 0 {
                let index = usize::from(gas.saturating_sub(1));
                if gas_count != 0 && index >= gas_count {
                    return Err(invalid("DSX sample gas index"));
                }
                if gas_count != 0 && active != Some(index) {
                    dive.events.push(Event::new(
                        sample.time,
                        EventKind::GasSwitch { gas_mix: index },
                    ));
                    active = Some(index);
                }
                if pressure != 0 {
                    if index >= 6 {
                        return Err(invalid("DSX tank index"));
                    }
                    while dive.tanks.len() <= index {
                        let mut tank = Tank::default();
                        if gas_count != 0 {
                            tank.gas_mix = Some(dive.tanks.len());
                        }
                        dive.tanks.push(tank);
                    }
                    sample.pressures.push(TankPressure::new(
                        index,
                        Pressure::from_psi(f64::from(pressure)),
                    ));
                }
            } else if pressure != 0 {
                return Err(invalid("DSX tank pressure without tank index"));
            }
        }
        dive.samples.push(sample);
    }
    Ok(elapsed)
}

/// Four-byte i330R freedive records, specified in "Freedive samples".
fn decode_freedive_samples(profile: &[u8], dive: &mut Dive) -> Result<u64> {
    let mut elapsed = 0u64;
    for raw in profile.as_chunks::<4>().0 {
        if raw.iter().all(|&b| b == 255) {
            continue;
        }
        elapsed = elapsed
            .checked_add(1)
            .ok_or_else(|| invalid("i330R elapsed time overflow"))?;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(elapsed);
        sample.depth = Some(Depth::from_feet(
            f64::from(Reader::new(raw).u16_le(0)?) / 10.0,
        ));
        dive.samples.push(sample);
    }
    Ok(elapsed)
}
