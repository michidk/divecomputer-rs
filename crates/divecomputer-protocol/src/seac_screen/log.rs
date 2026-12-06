use super::invalid;
use alloc::{format, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Result,
    bytes::Reader,
    checksum::CRC_16_IBM_3740,
    dive::{Deco, DecoModel, Dive, DiveMode, Event, EventKind, GasMix, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};
fn valid(record: &[u8], kind: u8, number: u32) -> Result<()> {
    let r = Reader::new(record);
    if record.len() != 64
        || CRC_16_IBM_3740.checksum(record) != 0
        || r.u8(61)? != kind
        || r.u32_le(0)? != number
    {
        return Err(invalid("record CRC, type or dive number"));
    }
    Ok(())
}
pub(super) fn header_valid(data: &[u8], number: u32) -> Result<()> {
    let r = Reader::new(data);
    valid(r.slice(0, 64)?, 0xcf, number)?;
    valid(r.slice(64, 64)?, 0xc0, number)
}
pub(super) fn record_size(data: &[u8]) -> Result<u32> {
    Reader::new(data)
        .u32_le(0x44)?
        .checked_mul(64)
        .and_then(|n| n.checked_add(128))
        .ok_or_else(|| invalid("sample count overflow"))
}
/// Parses CRC-protected header/sample records for Action/Screen (`model` 1/2) or Tablet (16).
/// Stored UTC is converted to the recorded local offset, including fractional-hour zones.
/// Decompression times follow the specification's seconds assumption.
/// # Errors
/// Unknown model, record CRC/type/number mismatch, sample count/date/time/gas/GF errors.
pub fn parse(data: &[u8], model: u32) -> Result<Dive> {
    if !matches!(model, 1 | 2 | 16) {
        return Err(invalid("unknown model"));
    }
    let r = Reader::new(data);
    let number = r.u32_le(0)?;
    header_valid(data, number)?;
    if usize::try_from(record_size(data)?).ok() != Some(data.len()) {
        return Err(invalid("sample count disagrees with dive length"));
    }
    let mut dive = Dive::default();
    dive.number = Some(number);
    dive.device.brand = Some("Seac".into());
    dive.device.model = Some(format!("{model}"));
    let (start, offset) = date(r)?;
    dive.start = Some(start);
    dive.utc_offset = Some(offset);
    dive.mode = Some(match r.u8(0x26)? {
        1 => DiveMode::OpenCircuit,
        2 => DiveMode::Gauge,
        3 => DiveMode::Freedive,
        _ => return Err(invalid("dive mode")),
    });
    dive.max_depth = Some(Depth::from_metres(f64::from(r.u16_le(0x62)?) / 100.0));
    dive.avg_depth = Some(Depth::from_metres(f64::from(r.u16_le(0x72)?) / 100.0));
    dive.duration = Some(Duration::from_secs(u64::from(r.u32_le(0x64)?)));
    dive.max_temperature = Some(Temperature::from_celsius(
        f64::from(r.u16_le(0x68)?) / 100.0,
    ));
    dive.min_temperature = Some(Temperature::from_celsius(
        f64::from(r.u16_le(0x6a)?) / 100.0,
    ));
    samples(data, model, number, &mut dive)?;

    Ok(dive)
}
fn date(r: Reader<'_>) -> Result<(jiff::civil::DateTime, i32)> {
    const MINUTES: [i32; 42] = [
        -720, -660, -600, -570, -540, -480, -420, -360, -300, -270, -240, -210, -180, -120, -60, 0,
        60, 120, 180, 210, 240, 270, 300, 330, 345, 360, 390, 420, 480, 525, 540, 570, 585, 600,
        630, 660, 690, 720, 765, 780, 825, 840,
    ];
    let offset = MINUTES
        .get(usize::from(r.u8(10)?))
        .copied()
        .ok_or_else(|| invalid("timezone index"))?
        .saturating_mul(60);
    let component = |at| i8::try_from(r.u8(at)?).map_err(|_| invalid("date component"));
    let utc = jiff::civil::DateTime::new(
        2000i16.saturating_add(i16::from(r.u8(16)?)),
        component(15)?,
        component(14)?,
        component(11)?,
        component(12)?,
        component(13)?,
        0,
    )
    .map_err(|_| invalid("calendar date"))?;
    let timestamp = jiff::tz::Offset::UTC
        .to_timestamp(utc)
        .map_err(|_| invalid("UTC timestamp"))?;
    let zone = jiff::tz::Offset::from_seconds(offset).map_err(|_| invalid("timezone offset"))?;
    Ok((zone.to_datetime(timestamp), offset))
}

fn samples(data: &[u8], model: u32, number: u32, dive: &mut Dive) -> Result<()> {
    let mut previous = 0u64;
    let mut active = None;
    let mut gases = Vec::new();
    for record in data
        .get(128..)
        .ok_or_else(|| invalid("sample region"))?
        .chunks_exact(64)
    {
        valid(record, 0xaa, number)?;
        let r = Reader::new(record);
        let time = u64::from(r.u32_le(4)?);
        if time < previous {
            return Err(invalid("sample time decreases"));
        }
        previous = time;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(time);
        sample.depth = Some(Depth::from_metres(f64::from(r.u16_le(8)?) / 100.0));
        sample.temperature = Some(Temperature::from_celsius(f64::from(r.u16_le(10)?) / 100.0));
        sample.cns = Some(f64::from(r.u16_le(22)?));
        let oxygen = r.u8(12)?;
        if oxygen > 100 {
            return Err(invalid("sample oxygen"));
        }
        if oxygen != 0 {
            let index = if let Some(index) = gases.iter().position(|&gas| gas == oxygen) {
                index
            } else {
                if gases.len() >= 2 {
                    return Err(invalid("more than two gases"));
                }
                gases.push(oxygen);
                dive.gas_mixes.push(GasMix::new(
                    GasFraction::from_percent(f64::from(oxygen)),
                    GasFraction::from_percent(0.0),
                    None,
                ));
                gases.len().saturating_sub(1)
            };
            if active != Some(index) {
                dive.events.push(Event::new(
                    sample.time,
                    EventKind::GasSwitch { gas_mix: index },
                ));
                active = Some(index);
            }
        }
        let stop = r.u16_le(14)?;
        sample.deco = Some(if stop == 0 {
            Deco::Ndl {
                time: Duration::from_secs(u64::from(r.u16_le(18)?)),
            }
        } else {
            Deco::Stop {
                depth: Depth::from_metres(f64::from(stop) / 100.0),
                time: Some(Duration::from_secs(u64::from(r.u16_le(16)?))),
            }
        });
        if model == 16 {
            let pressure = r.u16_le(20)?;
            if pressure != 0 {
                let value = Pressure::from_bar(f64::from(pressure));
                if dive.tanks.is_empty() {
                    let mut tank = Tank::default();
                    tank.begin_pressure = Some(value);
                    dive.tanks.push(tank);
                }
                if let Some(tank) = dive.tanks.first_mut() {
                    tank.end_pressure = Some(value);
                }
                sample.pressures.push(TankPressure::new(0, value));
            }
        }
        if dive.deco_model.is_none() {
            let high = r.u8(59)?;
            let low = r.u8(60)?;
            if high != 0 || low != 0 {
                if low > high || high > 100 {
                    return Err(invalid("gradient factors"));
                }
                dive.deco_model = Some(DecoModel::Buhlmann {
                    gf_low: low,
                    gf_high: high,
                });
            }
        }
        dive.samples.push(sample);
    }
    Ok(())
}
