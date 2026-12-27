use super::{Reader, Result};
use crate::error::invalid;
use crate::{
    dive::{Dive, Event, EventKind, GasMix, Sample, Tank},
    units::{Depth, GasFraction, Pressure, Temperature},
};
use alloc::format;
use core::time::Duration;
/// Local host wall time observed when the transfer started, and the device clock
/// read in that transfer. The device stores no epoch or UTC offset.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ClockCorrelation {
    host: jiff::civil::DateTime,
    device: u32,
}
impl ClockCorrelation {
    /// Associates local host wall time with device half-second ticks.
    #[must_use]
    pub const fn new(host: jiff::civil::DateTime, device: u32) -> Self {
        Self { host, device }
    }
}
/// Parses a shared Aladin/Memomouse record using an explicit clock correlation.
/// Unknown warnings and per-minute bytes remain vendor events.
///
/// # Errors
/// Rejects truncated records, invalid BCD/gas values and unrepresentable dates.
pub fn parse(data: &[u8], correlation: ClockCorrelation) -> Result<Dive> {
    let r = Reader::new(data);
    let length = usize::from(r.u16_le(16)?);
    if data.len() != 18usize.saturating_add(length) {
        return Err(invalid("record size"));
    }
    let model = r.u8(3)?;
    let profile = r.slice(18, length)?;
    let fixed = match model >> 4 {
        15 => 24,
        10 => 25,
        _ => 22,
    };
    let minutes = r.u8(5)?;
    if minutes & 15 > 9 || minutes >> 4 > 9 {
        return Err(invalid("duration BCD"));
    }
    let minutes = u64::from(minutes >> 4)
        .saturating_mul(10)
        .saturating_add(u64::from(minutes & 15))
        .saturating_add(if r.u8(4)? & 4 != 0 { 100 } else { 0 });
    let delta = i64::from(r.u32_le(11)?)
        .saturating_sub(i64::from(correlation.device))
        .saturating_mul(500);
    let mut dive = Dive::default();
    dive.start = Some(
        correlation
            .host
            .checked_add(jiff::Span::new().milliseconds(delta))
            .map_err(|_| invalid("clock correlation"))?,
    );
    dive.duration = Some(Duration::from_secs(minutes.saturating_mul(60)));
    dive.max_depth = Some(Depth::from_metres(
        f64::from(r.u16_be(6)? >> 6) * 10.0 / 64.0,
    ));
    dive.min_temperature = Some(Temperature::from_celsius(
        f64::from(i8::from_ne_bytes([r.u8(15)?])) / 4.0,
    ));
    dive.device.brand = Some("Uwatec".into());
    dive.device.model = Some(format!("Aladin {model:02X}"));
    let serial = r
        .slice(0, 3)?
        .iter()
        .fold(0u32, |value, byte| (value << 8) | u32::from(*byte));
    dive.device.serial = Some(format!("{serial}"));
    let oxygen = if profile.len() < fixed {
        21
    } else {
        match model >> 4 {
            10 => Reader::new(profile).u8(23)?,
            15 => {
                let value = Reader::new(profile).u8(23)? & 15;
                if value == 0 {
                    21
                } else {
                    20u8.saturating_add(value.saturating_mul(2))
                }
            }
            _ => 21,
        }
    };
    if oxygen > 100 {
        return Err(invalid("oxygen percentage"));
    }
    dive.gas_mixes.push(GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(0.0),
        None,
    ));
    let pressure = r.u8(10)?;
    if pressure != 0 {
        let mut tank = Tank::default();
        tank.gas_mix = Some(0);
        tank.begin_pressure = Some(if model == 0x1c {
            Pressure::from_psi(f64::from(pressure) * 20.0)
        } else {
            Pressure::from_bar(f64::from(pressure))
        });
        dive.tanks.push(tank);
    }
    if profile.len() < fixed {
        return Ok(dive);
    }
    parse_samples(profile, fixed, model, &mut dive)?;
    Ok(dive)
}

fn parse_samples(profile: &[u8], fixed: usize, model: u8, dive: &mut Dive) -> Result<()> {
    let samples = Reader::new(profile);
    let mut offset = fixed;
    let mut number = 0u32;
    while offset < profile.len() {
        let word = samples.u16_be(offset)?;
        offset = offset.saturating_add(2);
        number = number.saturating_add(1);
        let time = Duration::from_secs(u64::from(number).saturating_mul(20));
        let mut sample = Sample::default();
        sample.time = time;
        sample.depth = Some(Depth::from_metres(f64::from(word >> 6) * 10.0 / 64.0));
        dive.samples.push(sample);
        if word & 63 != 0 {
            dive.events.push(Event::new(
                time,
                EventKind::Vendor {
                    code: 0,
                    value: u32::from(word & 63),
                },
            ));
        }
        if number % 3 == 0 {
            let extra = if model >> 4 == 10 { 2 } else { 1 };
            for (i, byte) in samples.slice(offset, extra)?.iter().enumerate() {
                dive.events.push(Event::new(
                    time,
                    EventKind::Vendor {
                        code: 1u32
                            .saturating_add(u32::try_from(i).map_err(|_| invalid("extra byte"))?),
                        value: u32::from(*byte),
                    },
                ));
            }
            offset = offset.saturating_add(extra);
        }
    }
    Ok(())
}
