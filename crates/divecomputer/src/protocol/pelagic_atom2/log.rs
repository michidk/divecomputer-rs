//! Pure Atom2 parsing (spec: "Dive data format"). No transport or host clock.
use super::{Model, bcd, byte, invalid, word, word_be};
use crate::{
    Error, Result,
    dive::{Deco, Dive, DiveMode, Event, EventKind, GasMix, Salinity, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};
use alloc::format;
use core::time::Duration;

/// Parses a combined `[logbook entry][profile]` record using its device model.
///
/// Two-digit years are relative to 2000. For models recording only a final year digit,
/// use [`parse_with_year`] to apply the specification's host-relative decade rule.
/// The mainline column of the specification is used where it lists conflicting facts:
/// i770R duration/minimum temperature come from its footer, depth uses mask 0x0FFF,
/// water flag set means fresh, and its AA pressure uses the default 2-psi form.
///
/// # Errors
/// Unsupported model geometry, truncated header/footer/sample, invalid BCD/calendar,
/// impossible gas mixture, backwards absolute sample time or more than one million
/// emitted samples (including expanded surface intervals).
pub fn parse(data: &[u8], model: Model) -> Result<Dive> {
    decode(data, model, None)
}

/// Parses a record, resolving single-digit years to the most recent matching year no
/// later than `reference_year`. The reference year must be in 2010..=9999.
///
/// # Errors
/// Invalid reference year or any error described by [`parse`].
pub fn parse_with_year(data: &[u8], model: Model, reference_year: i16) -> Result<Dive> {
    if !(2010..=9999).contains(&reference_year) {
        return Err(invalid("reference year outside 2010..9999"));
    }
    decode(data, model, Some(reference_year))
}

/// Parses i450T's alternate freedive records, including the 32-byte logbook entry.
/// The format has a 64-byte combined header and no footer. Depth samples use the
/// documented unmasked 1/16-foot value at one-second intervals. Erased FF samples
/// are skipped; zero-depth samples are retained. The date has a two-digit year
/// relative to 2000, with no known timezone. This format is single-source.
///
/// # Errors
/// Invalid geometry, BCD/calendar values, truncated samples or more than one million samples.
pub fn parse_i450t_freedive(data: &[u8]) -> Result<Dive> {
    let profile = data
        .get(64..)
        .filter(|bytes| bytes.len() % 4 == 0)
        .ok_or_else(|| invalid("i450T freedive geometry"))?;
    let start = jiff::civil::DateTime::new(
        2000i16.saturating_add(i16::from(bcd(byte(data, 6)?)?)),
        i8::try_from(byte(data, 7)? & 15).map_err(|_| invalid("i450T freedive month"))?,
        i8::try_from(bcd(byte(data, 8)? & 0x3f)?).map_err(|_| invalid("i450T freedive day"))?,
        i8::try_from(bcd(byte(data, 13)? & 0x1f)?).map_err(|_| invalid("i450T freedive hour"))?,
        i8::try_from(bcd(byte(data, 12)? & 0x7f)?).map_err(|_| invalid("i450T freedive minute"))?,
        0,
        0,
    )
    .map_err(|_| invalid("i450T freedive calendar"))?;
    let mut dive = Dive::default();
    dive.start = Some(start);
    dive.mode = Some(DiveMode::Freedive);
    dive.device.model = Some(Model::from_code(0x4641)?.name().into());
    dive.device.brand = Some("Aqualung".into());
    let mut elapsed = Duration::ZERO;
    let mut maximum = None::<u16>;
    for raw in profile.chunks_exact(4) {
        if raw.iter().all(|byte| *byte == 0xff) {
            continue;
        }
        let depth = word(raw, 0)?;
        maximum = Some(maximum.unwrap_or(0).max(depth));
        elapsed = elapsed
            .checked_add(Duration::from_secs(1))
            .ok_or_else(|| invalid("i450T freedive sample time"))?;
        let mut sample = Sample::default();
        sample.time = elapsed;
        sample.depth = Some(Depth::from_feet(f64::from(depth) / 16.0));
        push_sample(&mut dive, sample)?;
    }
    dive.duration = Some(elapsed);
    dive.max_depth = maximum.map(|value| Depth::from_feet(f64::from(value) / 16.0));
    Ok(dive)
}

#[derive(Clone, Copy)]
struct Geometry {
    header: usize,
    footer: usize,
    date: u8,
    gases: usize,
    oxygen: usize,
    stride: usize,
    sample: usize,
}

fn decode(data: &[u8], model: Model, reference_year: Option<i16>) -> Result<Dive> {
    let code = model.code();
    if code == 0x4354 {
        return crate::protocol::pelagic_veo250::parse(
            data,
            crate::protocol::pelagic_veo250::Model::ReactProWhite,
        );
    }
    let geometry = geometry(code)?;
    let end = data
        .len()
        .checked_sub(geometry.footer)
        .filter(|&end| end >= geometry.header)
        .ok_or_else(|| invalid("truncated log header/footer"))?;
    let mut dive = decode_header(data, model, reference_year, geometry, end)?;
    let mode = mode(data, code)?;
    let freedive = mode == DiveMode::Freedive;
    let interval = interval(data, code, freedive)?;
    let mut state = State::new(data, code, geometry, freedive)?;
    if let Some(index) = state.tank {
        ensure_tank(
            &mut dive,
            index,
            u16::try_from(state.pressure).map_err(|_| invalid("initial tank pressure"))?,
        )?;
    }
    let sample_size = if freedive {
        if geometry.footer == 0 { 2 } else { 4 }
    } else {
        geometry.sample
    };
    let mut cursor = geometry.header;
    while cursor < end {
        let kind = byte(data, cursor)?;
        let size = if !freedive && kind == 0xBB {
            16
        } else {
            sample_size
        };
        let next = cursor
            .checked_add(size)
            .filter(|&next| next <= end)
            .ok_or_else(|| invalid(&format!("truncated sample at {cursor:#x}")))?;
        let sample = data
            .get(cursor..next)
            .ok_or_else(|| invalid("sample bounds"))?;
        cursor = next;
        if sample.iter().all(|&value| value == 0xFF)
            || (!freedive && sample.iter().all(|&value| value == 0))
        {
            continue;
        }
        if !freedive
            && decode_special(&mut dive, &mut state, sample, code, interval).map_err(|error| {
                invalid(&format!(
                    "special sample at {:#x}: {error}",
                    cursor.saturating_sub(size)
                ))
            })?
        {
            continue;
        }
        let Some(time) = sample_time(sample, code, freedive, interval, &state)? else {
            continue;
        };
        state.elapsed = time;
        let mut parsed = Sample::default();
        parsed.time = time;
        if freedive {
            parsed.depth = Some(Depth::from_feet(f64::from(word(sample, 0)?) / 16.0));
        } else {
            decode_sample(&mut dive, &mut parsed, &mut state, sample, code)?;
        }
        push_sample(&mut dive, parsed)?;
    }
    if dive.duration.is_none() {
        dive.duration = Some(state.elapsed);
    }
    Ok(dive)
}

fn sample_time(
    sample: &[u8],
    code: u16,
    freedive: bool,
    interval: Duration,
    state: &State,
) -> Result<Option<Duration>> {
    let time = if !freedive && matches!(code, 0x4641 | 0x4743) {
        let minutes = bcd(byte(sample, 0)?)?;
        let seconds = bcd(byte(sample, 2)?)?;
        if minutes >= 60 || seconds >= 60 {
            return Err(invalid("absolute sample time"));
        }
        let hours = bcd(byte(sample, 1)? & 0x0F)?;
        let absolute = Duration::from_secs(
            u64::from(hours)
                .saturating_mul(3600)
                .saturating_add(u64::from(minutes).saturating_mul(60))
                .saturating_add(u64::from(seconds)),
        );
        // Surface records shift the subsequent absolute sample time axis.
        let surface_time = state.surface;
        let time = absolute
            .checked_add(surface_time)
            .ok_or_else(|| invalid("absolute sample time overflow"))?;
        if time < state.elapsed {
            return Err(invalid("sample time goes backwards"));
        }
        if time == state.elapsed {
            return Ok(None);
        }
        time
    } else {
        state
            .elapsed
            .checked_add(interval)
            .ok_or_else(|| invalid("sample time overflow"))?
    };
    Ok(Some(time))
}

fn decode_special(
    dive: &mut Dive,
    state: &mut State,
    sample: &[u8],
    code: u16,
    interval: Duration,
) -> Result<bool> {
    let kind = byte(sample, 0)?;
    if kind == 0xAA {
        let (tank, pressure) = if matches!(code, 0x4347 | 0x4348) {
            (1, word(sample, 6)? & 0x0FFF)
        } else if matches!(code, 0x454C | 0x4557 | 0x455A | 0x4647 | 0x4742) {
            (byte(sample, 1)? & 3, word(sample, 6)? & 0x0FFF)
        } else {
            (
                byte(sample, 1)? & 3,
                (word_be(
                    sample,
                    if matches!(code, 0x4342 | 0x4257 | 0x4453) {
                        3
                    } else {
                        4
                    },
                )? & 0x0FFF)
                    .saturating_mul(2),
            )
        };
        state.pressure = i32::from(pressure);
        state.tank = if tank == 0 || pressure == 10000 {
            None
        } else {
            Some(usize::from(tank.saturating_sub(1)))
        };
        if let Some(index) = state.tank {
            ensure_tank(dive, index, pressure)?;
        }
        return Ok(true);
    }
    if kind == 0xBB {
        let millis = surface_interval(sample, code)?.as_millis();
        let steps = millis
            .checked_div(interval.as_millis())
            .ok_or_else(|| invalid("zero sample interval"))?;
        for _ in 0..steps {
            state.elapsed = state
                .elapsed
                .checked_add(interval)
                .ok_or_else(|| invalid("surface interval time overflow"))?;
            state.surface = state
                .surface
                .checked_add(interval)
                .ok_or_else(|| invalid("surface offset overflow"))?;
            let mut surface = Sample::default();
            surface.time = state.elapsed;
            surface.depth = Some(Depth::from_metres(0.0));
            push_sample(dive, surface)?;
        }
        return Ok(true);
    }
    Ok(false)
}

/// i770R captures use binary surface minutes/seconds; older formats use BCD.
fn surface_interval(sample: &[u8], code: u16) -> Result<Duration> {
    let decode = |offset| {
        let value = byte(sample, offset)?;
        if code == 0x4651 {
            Ok(value)
        } else {
            bcd(value)
        }
    };
    let minutes = decode(1)?;
    let seconds = decode(2)?;
    if seconds >= 60 {
        return Err(invalid("surface interval seconds"));
    }
    Ok(Duration::from_secs(
        u64::from(minutes)
            .saturating_mul(60)
            .saturating_add(u64::from(seconds)),
    ))
}

fn decode_header(
    data: &[u8],
    model: Model,
    reference_year: Option<i16>,
    geometry: Geometry,
    end: usize,
) -> Result<Dive> {
    let code = model.code();
    let mut dive = Dive::default();
    dive.start = Some(
        date(data, geometry.date, reference_year)
            .map_err(|error| invalid(&format!("header date: {error}")))?,
    );
    dive.device.model = Some(model.name().into());
    dive.device.brand = model.name().split_once(' ').map(|(brand, _)| brand.into());
    let mode = mode(data, code)?;
    dive.mode = Some(mode);
    let freedive = mode == DiveMode::Freedive;
    if matches!(code, 0x454C | 0x4557 | 0x455A | 0x4651) {
        dive.salinity = Some(if byte(data, 0x18)? & 0x80 != 0 {
            Salinity::Fresh
        } else {
            Salinity::Salt
        });
    }
    if geometry.footer != 0 {
        dive.max_depth = Some(Depth::from_feet(
            f64::from(word(data, end.saturating_add(4))? & 0x0FFF) / 16.0,
        ));
    } else {
        dive.max_depth = Some(Depth::from_feet(f64::from(word(data, 4)?) / 16.0));
        let seconds = u64::from(bcd(byte(data, 2)?)?)
            .saturating_add(u64::from(bcd(byte(data, 3)?)?).saturating_mul(60));
        dive.duration = Some(Duration::from_secs(seconds));
    }
    if code == 0x4651 {
        dive.duration = Some(Duration::from_secs(
            u64::from(word(data, end)? & 0x7FFF).saturating_mul(60),
        ));
        dive.min_temperature = Some(Temperature::from_fahrenheit(f64::from(byte(
            data,
            end.saturating_add(6),
        )?)));
    }
    let gas_count = if freedive {
        0
    } else if matches!(code, 0x454C | 0x4557 | 0x455A | 0x4647 | 0x4742) {
        let flags = byte(data, 0x39)?;
        if flags & 4 != 0 {
            1
        } else if flags & 8 != 0 {
            2
        } else if flags & 16 != 0 {
            3
        } else {
            4
        }
    } else {
        geometry.gases
    };
    for gas in 0..gas_count {
        let oxygen = byte(
            data,
            geometry
                .oxygen
                .saturating_add(gas.saturating_mul(geometry.stride)),
        )?;
        let oxygen = if oxygen == 0 { 21 } else { oxygen };
        let helium = if code == 0x4542 {
            byte(data, 0x48usize.saturating_add(gas))?
        } else {
            0
        };
        if u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
            return Err(invalid("gas percentages exceed 100"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(f64::from(helium)),
            None,
        ));
    }
    Ok(dive)
}

struct State {
    elapsed: Duration,
    surface: Duration,
    tank: Option<usize>,
    pressure: i32,
    temperature: i16,
}
impl State {
    fn new(data: &[u8], code: u16, geometry: Geometry, freedive: bool) -> Result<Self> {
        let header_sample = if matches!(code, 0x4447 | 0x4452 | 0x4457 | 0x4555 | 0x4556) {
            0x30
        } else {
            geometry.header.saturating_sub(8)
        };
        let pressure_present = !freedive && has_pressure(code);
        let initial_pressure = if pressure_present {
            word(
                data,
                if matches!(code, 0x454C | 0x4557 | 0x455A) {
                    header_sample.saturating_add(16)
                } else {
                    header_sample.saturating_add(2)
                },
            )?
        } else {
            10000
        };
        Ok(Self {
            elapsed: Duration::ZERO,
            tank: if initial_pressure == 10000 {
                None
            } else {
                Some(0)
            },
            pressure: i32::from(initial_pressure),
            surface: Duration::ZERO,
            temperature: i16::from(byte(data, header_sample.saturating_add(7))?),
        })
    }
}

fn push_sample(dive: &mut Dive, sample: Sample) -> Result<()> {
    if dive.samples.len() >= 1_000_000 {
        return Err(invalid("expanded sample count exceeds one million"));
    }
    dive.samples.push(sample);
    Ok(())
}
fn ensure_tank(dive: &mut Dive, index: usize, pressure: u16) -> Result<()> {
    if index >= 4 {
        return Err(invalid("tank number outside 1..4"));
    }
    while dive.tanks.len() <= index {
        dive.tanks.push(Tank::default());
    }
    let tank = dive
        .tanks
        .get_mut(index)
        .ok_or_else(|| invalid("tank index"))?;
    if tank.begin_pressure.is_none() {
        tank.begin_pressure = Some(Pressure::from_psi(f64::from(pressure)));
    }
    Ok(())
}
fn has_pressure(code: u16) -> bool {
    !matches!(
        code,
        0x4344
            | 0x4345
            | 0x434D
            | 0x4357
            | 0x4359
            | 0x435A
            | 0x4441
            | 0x4446
            | 0x4450
            | 0x445A
            | 0x4543
            | 0x4549
            | 0x454E
            | 0x4550
            | 0x4553
            | 0x4554
            | 0x4559
            | 0x4646
            | 0x4648
            | 0x4649
            | 0x464E
            | 0x4653
            | 0x4654
            | 0x4745
            | 0x4749
    )
}
fn decode_temperature(
    parsed: &mut Sample,
    state: &mut State,
    sample: &[u8],
    code: u16,
) -> Result<()> {
    let temperature = match code {
        0x4250 | 0x4344 | 0x4345 | 0x4357 | 0x4441 => i16::from(byte(sample, 6)?),
        0x434E | 0x4359 | 0x435A | 0x4446 | 0x4449 | 0x4451 | 0x445A | 0x454B | 0x4559 | 0x4641
        | 0x4646 | 0x4648 | 0x4649 | 0x464E | 0x4653 | 0x4654 | 0x4743 | 0x4745 | 0x4749
        | 0x474B => i16::from(byte(sample, 3)?),
        0x4450 | 0x4542 => i16::from(byte(sample, 1)?),
        0x454E => i16::from(byte(sample, 7)?),
        0x454C | 0x4552 | 0x4557 | 0x455A | 0x4647 | 0x4651 | 0x4742 => {
            i16::from(byte(sample, 11)?)
        }
        0x4447 | 0x444C | 0x4452 | 0x4456 | 0x4457 | 0x4555 | 0x4556 => {
            let s7 = byte(sample, 7)?;
            let s5 = byte(sample, 5)?;
            i16::from(((s7 >> 4) & 0x0F) | ((s7 & 0x0C) << 2) | ((s5 & 0x0C) << 4))
        }
        _ => {
            let (source, bit, invert) =
                if matches!(code, 0x4442 | 0x444B | 0x4545 | 0x4546 | 0x4657 | 0x4658) {
                    (5, 0x04, false)
                } else if matches!(code, 0x444D | 0x4548 | 0x4642 | 0x4652 | 0x4655 | 0x4656) {
                    (5, 0x04, true)
                } else {
                    (
                        0,
                        0x80,
                        matches!(
                            code,
                            0x4258 | 0x4259 | 0x4346 | 0x4347 | 0x4348 | 0x4353 | 0x4358 | 0x4455
                        ),
                    )
                };
            let negative = (byte(sample, source)? & bit != 0) != invert;
            let delta = i16::from((byte(sample, 7)? & 0x0C) >> 2);
            let value = if negative {
                state.temperature.checked_sub(delta)
            } else {
                state.temperature.checked_add(delta)
            }
            .ok_or_else(|| invalid("delta temperature overflow"))?;
            if !(0..=255).contains(&value) {
                return Err(invalid("delta temperature outside byte range"));
            }
            value
        }
    };
    state.temperature = temperature;
    parsed.temperature = Some(Temperature::from_fahrenheit(f64::from(temperature)));
    Ok(())
}

fn decode_deco(parsed: &mut Sample, sample: &[u8], code: u16) -> Result<()> {
    let deco = match code {
        0x454C | 0x4552 | 0x4557 | 0x455A | 0x4647 | 0x4651 | 0x4742 => {
            Some(((byte(sample, 15)? >> 4) & 7, word(sample, 6)? & 0x03FF))
        }
        0x4441 | 0x444D => Some((byte(sample, 5)? >> 4, word(sample, 4)? & 0x0FFF)),
        0x4542 => Some((byte(sample, 10)?, word(sample, 6)?)),
        0x4443 | 0x4456 | 0x4555 | 0x4556 | 0x4642 | 0x4652 | 0x4655 | 0x4656 => {
            Some((byte(sample, 5)? >> 4, word(sample, 4)? & 0x03FF))
        }
        0x434E | 0x4449 | 0x4451 | 0x454B | 0x4559 | 0x4641 | 0x4646 | 0x4648 | 0x4649 | 0x464E
        | 0x4653 | 0x4654 | 0x4743 | 0x4745 | 0x4749 | 0x474B => {
            Some((byte(sample, 7)? >> 4, word(sample, 6)? & 0x0FFF))
        }
        _ => None,
    };
    if let Some((stop, minutes)) = deco {
        let time = Duration::from_secs(u64::from(minutes).saturating_mul(60));
        parsed.deco = Some(if stop == 0 {
            Deco::Ndl { time }
        } else {
            Deco::Stop {
                depth: Depth::from_feet(f64::from(stop) * 10.0),
                time: Some(time),
            }
        });
    }
    Ok(())
}

fn sample_depth(sample: &[u8], code: u16) -> Result<Depth> {
    let depth = if code == 0x4250 {
        f64::from(byte(sample, 3)?)
    } else {
        let offset = if matches!(
            code,
            0x434E
                | 0x4359
                | 0x435A
                | 0x4446
                | 0x4449
                | 0x4451
                | 0x445A
                | 0x454B
                | 0x4559
                | 0x4641
                | 0x4646
                | 0x4648
                | 0x4649
                | 0x464E
                | 0x4653
                | 0x4654
                | 0x4743
                | 0x4745
                | 0x4749
                | 0x474B
        ) {
            4
        } else {
            2
        };
        f64::from(word(sample, offset)? & 0x0FFF) / 16.0
    };
    Ok(Depth::from_feet(depth))
}

fn decode_sample(
    dive: &mut Dive,
    parsed: &mut Sample,
    state: &mut State,
    sample: &[u8],
    code: u16,
) -> Result<()> {
    parsed.depth = Some(sample_depth(sample, code)?);
    decode_temperature(parsed, state, sample, code)?;
    if has_pressure(code) {
        let pressure = match code {
            0x434E | 0x4449 | 0x4451 | 0x454B | 0x4641 | 0x4743 | 0x474B => {
                i32::from(word(sample, 10)? & 0x0FFF)
            }
            0x4542 | 0x454C | 0x4552 | 0x4557 | 0x455A | 0x4647 | 0x4651 | 0x4742 => {
                i32::from(word(sample, 4)?)
            }
            0x4442 | 0x4447 | 0x444C | 0x444D | 0x4452 | 0x4456 | 0x4457 | 0x4546 | 0x4548
            | 0x4555 | 0x4556 | 0x4642 | 0x4652 | 0x4655 | 0x4656 | 0x4658 => {
                i32::from((u16::from(byte(sample, 0)? & 3) << 8) | u16::from(byte(sample, 1)?))
                    .saturating_mul(5)
            }
            _ => {
                if state.tank.is_some() {
                    state
                        .pressure
                        .checked_sub(i32::from(byte(sample, 1)?))
                        .filter(|&value| value >= 0)
                        .ok_or_else(|| invalid("delta pressure below zero"))?
                } else {
                    state.pressure
                }
            }
        };
        state.pressure = pressure;
        if let Some(index) = state.tank {
            let pressure = Pressure::from_psi(f64::from(pressure));
            parsed.pressures.push(TankPressure::new(index, pressure));
            dive.tanks
                .get_mut(index)
                .ok_or_else(|| invalid("pressure tank index"))?
                .end_pressure = Some(pressure);
        }
    }
    decode_deco(parsed, sample, code)?;
    let remaining = match code {
        0x434E | 0x4449 | 0x4451 | 0x454B | 0x4552 | 0x4641 | 0x4651 | 0x4743 | 0x474B => {
            Some(word(sample, 8)? & 0x01FF)
        }
        0x4443 | 0x4555 | 0x4556 | 0x4642 | 0x4652 | 0x4655 | 0x4656 => {
            Some(word(sample, 6)? & 0x03FF)
        }
        0x4456 => Some(word(sample, 6)? & 0x01FF),
        _ => None,
    };
    parsed.gas_time_remaining =
        remaining.map(|minutes| Duration::from_secs(u64::from(minutes).saturating_mul(60)));
    if matches!(code, 0x434E | 0x4449 | 0x4451 | 0x454B | 0x474B) && byte(sample, 12)? & 0x80 != 0 {
        dive.events.push(Event::new(
            parsed.time,
            EventKind::Bookmark { heading: None },
        ));
    }
    if code == 0x4542 {
        let mix = byte(sample, 0)? & 7;
        if mix != 0 {
            let index = usize::from(mix.saturating_sub(1));
            if index >= dive.gas_mixes.len() {
                return Err(invalid("TX1 sample gas index"));
            }
            if dive.events.iter().rev().find_map(|event| match event.kind {
                EventKind::GasSwitch { gas_mix } => Some(gas_mix),
                _ => None,
            }) != Some(index)
            {
                dive.events.push(Event::new(
                    parsed.time,
                    EventKind::GasSwitch { gas_mix: index },
                ));
            }
        }
    }
    Ok(())
}

fn mode(data: &[u8], code: u16) -> Result<DiveMode> {
    let raw = match code {
        0x434D | 0x4543 | 0x4549 | 0x4550 | 0x4553 | 0x4554 => 2,
        0x4258 | 0x444D | 0x4455 => (byte(data, 2)? >> 6) & 3,
        0x4359 | 0x435A | 0x4450 => (byte(data, 1)? >> 5) & 3,
        _ => 0,
    };
    match raw {
        0 => Ok(DiveMode::OpenCircuit),
        1 => Ok(DiveMode::Gauge),
        2 => Ok(DiveMode::Freedive),
        _ => Err(invalid("undefined dive mode")),
    }
}
fn interval(data: &[u8], code: u16, freedive: bool) -> Result<Duration> {
    if matches!(code, 0x4549 | 0x4554) {
        return Ok(Duration::from_millis(match byte(data, 0x29)? & 3 {
            0 => 250,
            1 => 500,
            2 => 1000,
            _ => 2000,
        }));
    }
    if freedive {
        return Ok(Duration::from_secs(1));
    }
    let source = if matches!(
        code,
        0x454C | 0x4552 | 0x4557 | 0x455A | 0x4641 | 0x4647 | 0x4651 | 0x4742
    ) {
        0x1F
    } else {
        0x17
    };
    Ok(Duration::from_secs(match byte(data, source)? & 3 {
        0 => 2,
        1 => 15,
        2 => 30,
        _ => 60,
    }))
}
fn date(data: &[u8], format: u8, reference_year: Option<i16>) -> Result<jiff::civil::DateTime> {
    let b = |offset| byte(data, offset);
    let (minute, raw_hour, day, month, year, pm) = match format {
        b'A' => (
            bcd(b(0)?)?,
            bcd(b(1)? & 0x1F)?,
            bcd(b(3)? & 0x3F)?,
            b(4)? >> 4,
            bcd(((b(3)? & 0xC0) >> 2).saturating_add(b(4)? & 0x0F))?,
            b(1)? & 0x80 != 0,
        ),
        b'B' => (
            bcd(b(0)?)?,
            bcd(b(1)? & 0x1F)?,
            b(3)? & 0x1F,
            b(4)? >> 4,
            ((b(3)? & 0xE0) >> 1).saturating_add(b(4)? & 0x0F),
            b(1)? & 0x80 != 0,
        ),
        b'C' => (
            bcd(b(0)? & 0x7F)?,
            bcd(b(1)? & 0x1F)?,
            ((b(0)? & 0x80) >> 3).saturating_add(b(3)? >> 4),
            b(3)? & 0x0F,
            ((b(5)? & 0xE0) >> 5).saturating_add((b(7)? & 0xE0) >> 2),
            b(1)? & 0x80 != 0,
        ),
        b'D' => (
            bcd(b(0)?)?,
            bcd(b(1)? & 0x1F)?,
            ((b(3)? & 0x80) >> 3).saturating_add(b(5)? >> 4),
            b(7)? >> 4,
            b(3)? & 0x1F,
            b(1)? & 0x80 != 0,
        ),
        b'E' => (
            bcd(b(12)?)?,
            bcd(b(13)? & 0x7F)?,
            bcd(b(8)?)?,
            bcd(b(7)?)?,
            bcd(b(6)?)?,
            b(13)? & 0x80 != 0,
        ),
        b'F' => (
            b(10)?,
            b(11)?,
            bcd(b(15)?)?,
            bcd(b(14)?)?,
            bcd(b(13)?)?,
            b(1)? & 0x80 != 0,
        ),
        b'H' => (
            bcd(b(0)?)?,
            bcd(b(1)? & 0x1F)?,
            b(9)?,
            b(8)?,
            b(10)?,
            b(1)? & 0x80 != 0,
        ),
        _ => return Err(Error::Unsupported("Pelagic Atom2 date format")),
    };
    if minute >= 60 || raw_hour > 12 {
        return Err(invalid("date hour/minute range"));
    }
    let hour = (raw_hour % 12).saturating_add(if pm { 12 } else { 0 });
    let mut year_full = 2000i16.saturating_add(i16::from(year));
    if year < 10 {
        if let Some(reference) = reference_year {
            year_full = reference
                .saturating_sub(reference % 10)
                .saturating_add(i16::from(year));
            if year_full > reference {
                year_full = year_full.saturating_sub(10);
            }
        }
    }
    jiff::civil::DateTime::new(
        year_full,
        i8::try_from(month).map_err(|_| invalid("month range"))?,
        i8::try_from(day).map_err(|_| invalid("day range"))?,
        i8::try_from(hour).map_err(|_| invalid("hour range"))?,
        i8::try_from(minute).map_err(|_| invalid("minute range"))?,
        0,
        0,
    )
    .map_err(|_| invalid("invalid calendar date"))
}

fn geometry(code: u16) -> Result<Geometry> {
    GEOMETRIES
        .iter()
        .find_map(|(model, geometry)| (*model == code).then_some(*geometry))
        .ok_or(Error::Unsupported("Pelagic Atom2 dive geometry"))
}

// Geometry values from the specification's per-model table, not executable fallbacks.
static GEOMETRIES: &[(u16, Geometry)] = &[
    (
        0x4250,
        Geometry {
            header: 40,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x24,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4257,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4258,
        Geometry {
            header: 72,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4259,
        Geometry {
            header: 72,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4342,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4344,
        Geometry {
            header: 56,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4345,
        Geometry {
            header: 56,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4346,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4347,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 1,
            oxygen: 0x33,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4348,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 1,
            oxygen: 0x33,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x434D,
        Geometry {
            header: 48,
            footer: 0,
            date: b'E',
            gases: 0,
            oxygen: 0,
            stride: 1,
            sample: 2,
        },
    ),
    (
        0x434E,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4350,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4353,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4357,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4358,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4359,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x435A,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4441,
        Geometry {
            header: 56,
            footer: 16,
            date: b'A',
            gases: 2,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4442,
        Geometry {
            header: 72,
            footer: 16,
            date: b'D',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4443,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4444,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4446,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4447,
        Geometry {
            header: 88,
            footer: 16,
            date: b'C',
            gases: 4,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4449,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x444B,
        Geometry {
            header: 72,
            footer: 16,
            date: b'D',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x444C,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x444D,
        Geometry {
            header: 72,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4450,
        Geometry {
            header: 56,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4451,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4452,
        Geometry {
            header: 88,
            footer: 16,
            date: b'C',
            gases: 4,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4453,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4455,
        Geometry {
            header: 72,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4456,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4457,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 4,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4458,
        Geometry {
            header: 72,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x445A,
        Geometry {
            header: 56,
            footer: 16,
            date: b'A',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4542,
        Geometry {
            header: 104,
            footer: 16,
            date: b'F',
            gases: 6,
            oxygen: 0x3E,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4543,
        Geometry {
            header: 48,
            footer: 0,
            date: b'E',
            gases: 0,
            oxygen: 0,
            stride: 1,
            sample: 2,
        },
    ),
    (
        0x4545,
        Geometry {
            header: 72,
            footer: 16,
            date: b'D',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4546,
        Geometry {
            header: 72,
            footer: 16,
            date: b'D',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4548,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4549,
        Geometry {
            header: 80,
            footer: 0,
            date: b'E',
            gases: 0,
            oxygen: 0,
            stride: 1,
            sample: 2,
        },
    ),
    (
        0x454B,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 4,
            oxygen: 0x28,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x454C,
        Geometry {
            header: 80,
            footer: 16,
            date: b'H',
            gases: 4,
            oxygen: 0x2A,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x454E,
        Geometry {
            header: 72,
            footer: 16,
            date: b'D',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4550,
        Geometry {
            header: 48,
            footer: 0,
            date: b'E',
            gases: 0,
            oxygen: 0,
            stride: 1,
            sample: 2,
        },
    ),
    (
        0x4552,
        Geometry {
            header: 48,
            footer: 16,
            date: b'H',
            gases: 4,
            oxygen: 0x24,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4553,
        Geometry {
            header: 48,
            footer: 0,
            date: b'E',
            gases: 0,
            oxygen: 0,
            stride: 1,
            sample: 2,
        },
    ),
    (
        0x4554,
        Geometry {
            header: 80,
            footer: 0,
            date: b'E',
            gases: 0,
            oxygen: 0,
            stride: 1,
            sample: 2,
        },
    ),
    (
        0x4555,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 4,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4556,
        Geometry {
            header: 72,
            footer: 16,
            date: b'C',
            gases: 4,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4557,
        Geometry {
            header: 80,
            footer: 16,
            date: b'H',
            gases: 4,
            oxygen: 0x2A,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4559,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x455A,
        Geometry {
            header: 80,
            footer: 16,
            date: b'H',
            gases: 4,
            oxygen: 0x2A,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4641,
        Geometry {
            header: 80,
            footer: 16,
            date: b'H',
            gases: 3,
            oxygen: 0x30,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4642,
        Geometry {
            header: 56,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4646,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4647,
        Geometry {
            header: 80,
            footer: 16,
            date: b'H',
            gases: 4,
            oxygen: 0x2A,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4648,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4649,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x464E,
        Geometry {
            header: 40,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x24,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4651,
        Geometry {
            header: 80,
            footer: 16,
            date: b'H',
            gases: 4,
            oxygen: 0x30,
            stride: 2,
            sample: 16,
        },
    ),
    (
        0x4652,
        Geometry {
            header: 40,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x24,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4653,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4654,
        Geometry {
            header: 56,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4655,
        Geometry {
            header: 40,
            footer: 16,
            date: b'C',
            gases: 1,
            oxygen: 0x24,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4656,
        Geometry {
            header: 40,
            footer: 16,
            date: b'B',
            gases: 3,
            oxygen: 0x24,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4657,
        Geometry {
            header: 72,
            footer: 16,
            date: b'D',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4658,
        Geometry {
            header: 72,
            footer: 16,
            date: b'D',
            gases: 3,
            oxygen: 0x44,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4742,
        Geometry {
            header: 80,
            footer: 16,
            date: b'H',
            gases: 4,
            oxygen: 0x2A,
            stride: 1,
            sample: 16,
        },
    ),
    (
        0x4743,
        Geometry {
            header: 56,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x28,
            stride: 2,
            sample: 16,
        },
    ),
    (
        0x4745,
        Geometry {
            header: 40,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x24,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x4749,
        Geometry {
            header: 40,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x24,
            stride: 1,
            sample: 8,
        },
    ),
    (
        0x474B,
        Geometry {
            header: 56,
            footer: 16,
            date: b'C',
            gases: 3,
            oxygen: 0x34,
            stride: 1,
            sample: 16,
        },
    ),
];

#[cfg(test)]
mod surface_tests {
    use super::*;

    #[test]
    fn binary_i770r_and_legacy_bcd_surface_times_are_distinct() {
        for (code, raw, expected) in [(0x4651, 0x1b, 87), (0x4651, 0x11, 77), (0x4648, 0x27, 87)] {
            assert_eq!(
                surface_interval(&[0xbb, 1, raw], code).ok(),
                Some(Duration::from_secs(expected))
            );
        }
        assert!(surface_interval(&[0xbb, 0, 0x1b], 0x4648).is_err());
        assert!(surface_interval(&[0xbb, 0, 60], 0x4651).is_err());
        assert!(surface_interval(&[0xbb, 0], 0x4651).is_err());
    }
}
