use super::{
    Result,
    fit::{self, Field, float32, number, signed},
    invalid,
};
use alloc::{collections::BTreeMap, format};
use core::time::Duration;
use divecomputer_core::{
    dive::{
        Deco, DecoModel, Dive, DiveMode, Event, EventKind, GasMix, GasUsage, Location, Salinity,
        Sample,
    },
    units::{Depth, GasFraction, HeartRate, Pressure, Temperature},
};
mod apnea;
mod extras;
pub(super) use apnea::parse_dives;

fn diving(sport: Option<u64>, sub: Option<u64>) -> bool {
    sport == Some(53) || sub.is_some_and(|v| matches!(v, 53..=57 | 63))
}
fn mode(sub: u64) -> Option<DiveMode> {
    match sub {
        53 | 54 => Some(DiveMode::OpenCircuit),
        55 => Some(DiveMode::Gauge),
        56 | 57 => Some(DiveMode::Freedive),
        63 => Some(DiveMode::ClosedCircuit),
        _ => None,
    }
}
fn timestamp(value: u64) -> Result<jiff::civil::DateTime> {
    if value < 0x1000_0000 {
        return Err(invalid("relative FIT time has no epoch"));
    }
    let seconds = i64::try_from(value)
        .map_err(|_| invalid("FIT timestamp"))?
        .checked_add(631_065_600)
        .ok_or_else(|| invalid("FIT epoch overflow"))?;
    Ok(jiff::tz::Offset::UTC.to_datetime(
        jiff::Timestamp::from_second(seconds).map_err(|_| invalid("FIT timestamp range"))?,
    ))
}
pub(super) fn inspect(data: &[u8]) -> Result<Option<u32>> {
    let mut dive = false;
    let mut start = None;
    let mut first = None;
    fit::visit(data, |kind, fields, time| {
        match kind {
            12 => dive |= diving(number(fields, 0), number(fields, 1)),
            18 => {
                dive |= diving(number(fields, 5), number(fields, 6));
                start = number(fields, 2)
                    .and_then(|v| u32::try_from(v).ok())
                    .or(start);
            }
            20 => {
                first = first.or(time);
            }
            268 => dive |= number(fields, 2).is_some(),
            _ => {}
        }
        Ok(())
    })?;
    if !dive {
        return Ok(None);
    }
    let time = start
        .or(first)
        .ok_or_else(|| invalid("dive has no start timestamp"))?;
    timestamp(u64::from(time))?;
    Ok(Some(time))
}
pub(super) fn parse(data: &[u8]) -> Result<Dive> {
    let start = inspect(data)?.ok_or(divecomputer_core::Error::Unsupported(
        "FIT activity is not a dive",
    ))?;
    let mut dive = Dive::default();
    dive.start = Some(timestamp(u64::from(start))?);
    dive.utc_offset = Some(0);
    dive.device.brand = Some("Garmin".into());
    let mut gases = BTreeMap::new();
    fit::visit(data, |kind, fields, _| {
        metadata(&mut dive, &mut gases, kind, fields)
    })?;
    let mut extras = extras::Context::prepare(data, &mut dive)?;
    let mut previous = Sample::default();
    previous.setpoint = extras.initial_setpoint(dive.mode);
    let mut last = 0u64;
    fit::visit(data, |kind, fields, time| {
        if !matches!(kind, 20 | 21 | 319) {
            return Ok(());
        }
        let time = time.ok_or_else(|| invalid("sample/event has no timestamp"))?;
        let seconds = u64::from(
            time.checked_sub(start)
                .ok_or_else(|| invalid("sample precedes dive start"))?,
        );
        if seconds < last {
            return Err(invalid("backward profile time"));
        }
        last = seconds;
        let elapsed = Duration::from_secs(seconds);
        if kind == 319 {
            extras.pressure(&mut dive, fields, elapsed)?;
        } else if kind == 20 {
            previous.time = elapsed;
            sample(&mut previous, fields)?;
            dive.samples.push(previous.clone());
        } else {
            let code = number(fields, 0).ok_or_else(|| invalid("event code"))?;
            let value = number(fields, 3).unwrap_or(0);
            if code == 56 {
                extras.setpoint(&mut dive, &mut previous, value, elapsed);
            }
            let kind = if code == 57 {
                let reference = number(fields, 3)
                    .ok_or_else(|| invalid("gas-switch event has no valid gas index"))?;
                let index = u16::try_from(reference).map_err(|_| invalid("gas index"))?;
                EventKind::GasSwitch {
                    gas_mix: *gases
                        .get(&index)
                        .ok_or_else(|| invalid("unknown event gas"))?,
                }
            } else {
                EventKind::Vendor {
                    code: u32::try_from(code).map_err(|_| invalid("event code"))?,
                    value: u32::try_from(value).map_err(|_| invalid("event value"))?,
                }
            };
            dive.events.push(Event::new(elapsed, kind));
        }
        Ok(())
    })?;
    Ok(dive)
}
fn metadata(
    dive: &mut Dive,
    gases: &mut BTreeMap<u16, usize>,
    kind: u16,
    fields: &[Field<'_>],
) -> Result<()> {
    match kind {
        0 | 23 => device_metadata(dive, kind, fields)?,
        12 => dive.mode = number(fields, 1).and_then(mode).or(dive.mode),
        18 => {
            if let Some(position) = start_position(fields)? {
                dive.location = Some(position);
            }
            dive.mode = number(fields, 6).and_then(mode).or(dive.mode);
            if let Some(duration) = number(fields, 7) {
                dive.duration = Some(Duration::from_millis(duration));
            }
            if let Some(value) = signed(fields, 150) {
                dive.min_temperature = Some(Temperature::from_celsius(f64::from(
                    i32::try_from(value).map_err(|_| invalid("temperature"))?,
                )));
            }
            dive.number = number(fields, 156)
                .and_then(|v| u32::try_from(v).ok())
                .or(dive.number);
        }
        258 => {
            if let Some(density) = float32(fields, 5)? {
                if !density.is_finite() || density <= 0.0 {
                    return Err(invalid("FIT water density must be finite and positive"));
                }
                dive.water_density = Some(f64::from(density));
            }
            dive.salinity = match number(fields, 4) {
                Some(0) => Some(Salinity::Fresh),
                Some(1) => Some(Salinity::Salt),
                Some(2) => Some(Salinity::En13319),
                _ => None,
            };
            if number(fields, 1) == Some(0) {
                if let (Some(low), Some(high)) = (number(fields, 2), number(fields, 3)) {
                    if low > 100 || high > 100 {
                        return Err(invalid("gradient factors"));
                    }
                    dive.deco_model = Some(DecoModel::Buhlmann {
                        gf_low: u8::try_from(low).map_err(|_| invalid("GF low"))?,
                        gf_high: u8::try_from(high).map_err(|_| invalid("GF high"))?,
                    });
                }
            }
        }
        259 => {
            if !matches!(number(fields, 2), Some(1 | 2)) {
                return Ok(());
            }
            let oxygen = number(fields, 1).ok_or_else(|| invalid("gas oxygen"))?;
            let helium =
                number(fields, 0).ok_or_else(|| invalid("gas helium is absent or invalid"))?;
            if oxygen.saturating_add(helium) > 100 {
                return Err(invalid("gas fractions"));
            }
            let index = u16::try_from(
                number(fields, 254).ok_or_else(|| invalid("gas message index"))? & 0xfff,
            )
            .map_err(|_| invalid("gas index"))?;
            let mix = GasMix::new(
                GasFraction::from_percent(f64::from(
                    u8::try_from(oxygen).map_err(|_| invalid("oxygen"))?,
                )),
                GasFraction::from_percent(f64::from(
                    u8::try_from(helium).map_err(|_| invalid("helium"))?,
                )),
                match number(fields, 3) {
                    Some(0) => Some(GasUsage::OpenCircuit),
                    Some(1) => Some(GasUsage::Diluent),
                    _ => None,
                },
            );
            if let Some(existing) = gases.get(&index) {
                if dive.gas_mixes.get(*existing) != Some(&mix) {
                    return Err(invalid("gas redefinition"));
                }
            } else {
                gases.insert(index, dive.gas_mixes.len());
                dive.gas_mixes.push(mix);
            }
        }
        268 => {
            if let Some(value) = number(fields, 2) {
                dive.avg_depth = Some(Depth::from_metres(as_f64(value)? / 1000.0));
            }
            if let Some(value) = number(fields, 3) {
                dive.max_depth = Some(Depth::from_metres(as_f64(value)? / 1000.0));
            }
            if let Some(value) = number(fields, 11) {
                dive.duration = Some(Duration::from_millis(value));
            }
            dive.number = number(fields, 10)
                .and_then(|v| u32::try_from(v).ok())
                .or(dive.number);
        }
        _ => {}
    }
    Ok(())
}
fn device_metadata(dive: &mut Dive, kind: u16, fields: &[Field<'_>]) -> Result<()> {
    if kind == 23 && number(fields, 0) != Some(0) {
        return Ok(());
    }
    if let Some(serial) = number(fields, 3) {
        dive.device.serial = Some(format!("{serial}"));
    }
    if let Some(product) = number(fields, if kind == 0 { 2 } else { 4 }) {
        dive.device.model = Some(format!("Product {product}"));
    }
    if kind == 23 {
        if let Some(version) = number(fields, 5) {
            let version =
                u16::try_from(version).map_err(|_| invalid("FIT software version range"))?;
            dive.device.firmware = Some(format!("{}.{:02}", version / 100, version % 100));
        }
    }
    Ok(())
}
// Session fields 3/4 are the recorded start position in signed semicircles.
// A missing coordinate cannot be combined with a coordinate from another message.
fn start_position(fields: &[Field<'_>]) -> Result<Option<Location>> {
    let (Some(latitude), Some(longitude)) = (signed(fields, 3), signed(fields, 4)) else {
        return Ok(None);
    };
    let degrees = |value| {
        i32::try_from(value)
            .map(|value| f64::from(value) * (180.0 / 2_147_483_648.0))
            .map_err(|_| invalid("FIT position exceeds sint32"))
    };
    let latitude = degrees(latitude)?;
    let longitude = degrees(longitude)?;
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        return Err(invalid("FIT session start position range"));
    }
    Ok(Some(Location::new(latitude, longitude)))
}
fn as_f64(value: u64) -> Result<f64> {
    Ok(f64::from(
        u32::try_from(value).map_err(|_| invalid("numeric field exceeds uint32"))?,
    ))
}
fn sample(sample: &mut Sample, fields: &[Field<'_>]) -> Result<()> {
    if let Some(value) = number(fields, 92) {
        sample.depth = Some(Depth::from_metres(as_f64(value)? / 1000.0));
    }
    if let Some(value) = signed(fields, 13) {
        sample.temperature = Some(Temperature::from_celsius(f64::from(
            i32::try_from(value).map_err(|_| invalid("temperature"))?,
        )));
    }
    if fields.iter().any(|field| field.number == 3) {
        sample.heart_rate = number(fields, 3)
            .map(|value| {
                u8::try_from(value)
                    .map(u16::from)
                    .map_err(|_| invalid("heart rate range"))
            })
            .transpose()?
            .and_then(HeartRate::from_beats_per_minute);
    }
    if let Some(value) = number(fields, 129) {
        sample.ppo2 = Some(Pressure::from_bar(as_f64(value)? / 100.0));
    }
    if let Some(value) = number(fields, 97) {
        sample.cns = Some(as_f64(value)?);
    }
    if let Some(depth) = number(fields, 93) {
        if depth != 0 {
            if let Some(time) = number(fields, 94) {
                sample.deco = Some(Deco::Stop {
                    depth: Depth::from_metres(as_f64(depth)? / 1000.0),
                    time: Duration::from_secs(time),
                });
            } else {
                sample.deco = None;
            }
        } else if let Some(time) = number(fields, 96) {
            sample.deco = Some(Deco::Ndl {
                time: Duration::from_secs(time),
            });
        }
    } else if let Some(time) = number(fields, 96) {
        sample.deco = Some(Deco::Ndl {
            time: Duration::from_secs(time),
        });
    }
    if let Some(value) = number(fields, 95) {
        sample.time_to_surface = Some(Duration::from_secs(value));
    }
    if let Some(value) = number(fields, 123) {
        sample.gas_time_remaining = Some(Duration::from_secs(value));
    }
    Ok(())
}
