use super::{Context, EmcCycle, Model, TickEpoch, invalid};
use core::time::Duration;
use divecomputer_core::{
    Result,
    bytes::Reader,
    dive::{Deco, Dive, DiveMode, Event, EventKind, GasMix, Salinity, Sample},
    units::{Depth, GasFraction, Temperature},
};
/// Parses a logbook entry with optional delta-profile bytes. Tick-counter dates are
/// absent unless the caller selected an explicit epoch interpretation.
///
/// # Errors
/// Rejects truncated headers/events, invalid dates, gas fractions and negative depths.
pub fn parse(data: &[u8], context: &Context) -> Result<Dive> {
    let model = context.model;
    let layout = model.layout();
    let reader = Reader::new(data);
    reader.slice(0, layout.header)?;
    let mut dive = Dive::default();
    dive.device.brand = Some("Cochran".into());
    dive.device.model = Some(alloc::format!("{model:?}"));
    dive.number = Some(u32::from(reader.u16_le(layout.number)?));
    dive.start = timestamp(&reader, *context)?;
    let unclosed = if let Some(offset) = layout.end {
        reader.u32_le(offset)? == u32::MAX
    } else {
        false
    };
    header_values(&reader, model, unclosed, &mut dive)?;
    let profile = data
        .get(layout.header..)
        .ok_or_else(|| invalid("profile boundary"))?;
    if profile.is_empty() {
        return Ok(dive);
    }
    if model == Model::CommanderTm {
        parse_tm(profile, &reader, &mut dive)?;
    } else {
        let profile = if unclosed {
            trim_surface_tail(profile, model.emc())?
        } else {
            profile
        };
        parse_profile(profile, &reader, *context, unclosed, &mut dive)?;
    }
    Ok(dive)
}
fn timestamp(reader: &Reader<'_>, context: Context) -> Result<Option<jiff::civil::DateTime>> {
    let model = context.model;
    if matches!(model, Model::CommanderTm | Model::CommanderI) {
        let offset = if model == Model::CommanderTm { 15 } else { 8 };
        let ticks = reader.u32_le(offset)?;
        let epoch = match context.epoch {
            TickEpoch::Unknown => return Ok(None),
            TickEpoch::LocalMidnight => 694_224_000i64,
            TickEpoch::FiveHourShift => 694_242_000,
        };
        let seconds = epoch
            .checked_add(i64::from(ticks))
            .ok_or_else(|| invalid("tick timestamp overflow"))?;
        let timestamp =
            jiff::Timestamp::from_second(seconds).map_err(|_| invalid("tick timestamp range"))?;
        return Ok(Some(jiff::tz::Offset::UTC.to_datetime(timestamp)));
    }
    let fields = reader.field::<6>(0)?;
    let [second, minute, hour, day, month, year] = if model == Model::CommanderIi {
        let [minute, second, day, hour, year, month] = fields;
        [second, minute, hour, day, month, year]
    } else {
        fields
    };
    let year = i16::from(year).saturating_add(if year > 91 { 1900 } else { 2000 });
    Ok(Some(
        jiff::civil::DateTime::new(
            year,
            i8::try_from(month).map_err(|_| invalid("month"))?,
            i8::try_from(day).map_err(|_| invalid("day"))?,
            i8::try_from(hour).map_err(|_| invalid("hour"))?,
            i8::try_from(minute).map_err(|_| invalid("minute"))?,
            i8::try_from(second).map_err(|_| invalid("second"))?,
            0,
        )
        .map_err(|_| invalid("local date"))?,
    ))
}
fn header_values(reader: &Reader<'_>, model: Model, unclosed: bool, dive: &mut Dive) -> Result<()> {
    let tm = model == Model::CommanderTm;
    let emc = model.emc();
    let (duration, maximum, average, minimum, high) = if tm {
        (57usize, 49usize, 51usize, 82usize, None)
    } else if emc {
        (304, 306, 310, 403, Some(407))
    } else {
        (166, 168, 170, 232, Some(233))
    };
    if !unclosed {
        let seconds = reader.u16_le(duration)?;
        dive.duration = (seconds != u16::MAX)
            .then_some(Duration::from_secs(u64::from(seconds).saturating_mul(60)));
        let raw = reader.u16_le(maximum)?;
        dive.max_depth = (raw != u16::MAX).then_some(Depth::from_feet(f64::from(raw) / 4.0));
        let raw = reader.u16_le(average)?;
        dive.avg_depth = (raw != u16::MAX).then_some(Depth::from_feet(f64::from(raw) / 4.0));
        let raw = reader.u8(minimum)?;
        dive.min_temperature =
            (raw != 255).then_some(Temperature::from_fahrenheit(f64::from(raw) / 2.0 + 20.0));
        if let Some(offset) = high {
            let raw = reader.u8(offset)?;
            dive.max_temperature =
                (raw != 255).then_some(Temperature::from_fahrenheit(f64::from(raw) / 2.0 + 20.0));
        }
    }
    if !tm {
        dive.salinity = Some(if matches!(reader.u8(24)? & 3, 0) {
            Salinity::Fresh
        } else {
            Salinity::Salt
        });
    }
    let oxygen_offset = if tm {
        74usize
    } else if emc {
        144
    } else {
        210
    };
    let gases = if emc { 3usize } else { 2 };
    for i in 0..gases {
        let oxygen =
            f64::from(reader.u16_le(oxygen_offset.saturating_add(i.saturating_mul(2)))?) / 256.0;
        let helium = if emc {
            f64::from(reader.u16_le(164usize.saturating_add(i.saturating_mul(2)))?) / 256.0
        } else {
            0.0
        };
        if oxygen + helium > 100.0 {
            return Err(invalid("gas fractions"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(oxygen),
            GasFraction::from_percent(helium),
            None,
        ));
    }
    Ok(())
}
struct State {
    depth: i64,
    scale: f64,
    temperature: f64,
    seconds: u64,
    ceiling: Option<u32>,
    ceiling_counter: u32,
    ndl: Option<Duration>,
    stop_time: Option<Duration>,
    in_deco: bool,
}
impl State {
    fn sample(&self, dive: &mut Dive) -> Result<()> {
        if self.depth < 0 {
            return Err(invalid("delta profile depth became negative"));
        }
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(self.seconds);
        sample.depth = Some(Depth::from_feet(
            f64::from(i32::try_from(self.depth).map_err(|_| invalid("depth range"))?) / self.scale,
        ));
        sample.temperature = Some(Temperature::from_fahrenheit(self.temperature));
        sample.ceiling = self.ceiling.map(|feet| Depth::from_feet(f64::from(feet)));
        sample.deco = if self.in_deco && self.stop_time.is_some() {
            sample
                .ceiling
                .filter(|depth| depth.metres() > 0.0)
                .map(|depth| Deco::Stop {
                    depth,
                    time: self.stop_time,
                })
        } else {
            self.ndl.map(|time| Deco::Ndl { time })
        };
        dive.samples.push(sample);
        Ok(())
    }
    fn delta(&mut self, raw: u8, factor: i64) -> Result<()> {
        let amount = i64::from(raw & 63)
            .checked_mul(factor)
            .ok_or_else(|| invalid("depth delta overflow"))?;
        self.depth = if raw & 64 != 0 {
            self.depth.checked_sub(amount)
        } else {
            self.depth.checked_add(amount)
        }
        .ok_or_else(|| invalid("depth accumulator overflow"))?;
        if self.depth < 0 {
            return Err(invalid("negative depth delta"));
        }
        Ok(())
    }
}
fn parse_tm(profile: &[u8], header: &Reader<'_>, dive: &mut Dive) -> Result<()> {
    let reader = Reader::new(profile);
    let interval = header.u8(72)?;
    if interval == 0 {
        return Err(invalid("TM sample interval"));
    }
    let mut state = State {
        depth: i64::from(reader.u8(1)?),
        scale: 2.0,
        temperature: f64::from(reader.u8(0)?) / 2.0,
        seconds: 0,
        ceiling: None,
        ceiling_counter: 0,
        ndl: None,
        stop_time: None,
        in_deco: false,
    };
    for byte in profile
        .get(2..)
        .ok_or_else(|| invalid("TM initial profile values"))?
    {
        if *byte < 128 {
            state.delta(*byte, 1)?;
            state.seconds = state.seconds.saturating_add(u64::from(interval));
            state.sample(dive)?;
        } else if *byte & 0x60 == 0 {
            let amount = f64::from(*byte & 15) / 2.0;
            if *byte & 16 != 0 {
                state.temperature -= amount;
            } else {
                state.temperature += amount;
            }
        } else {
            let event = [*byte];
            parse_event(&Reader::new(&event), 0, true, &mut state, dive)?;
        }
    }
    Ok(())
}
fn parse_profile(
    profile: &[u8],
    header: &Reader<'_>,
    context: Context,
    unclosed: bool,
    dive: &mut Dive,
) -> Result<()> {
    let model = context.model;
    let emc = model.emc();
    let initial_depth = header.u16_le(if emc {
        42
    } else if model == Model::CommanderI {
        54
    } else {
        56
    })?;
    let initial_temperature = header.u8(if emc {
        55
    } else if model == Model::CommanderI {
        43
    } else {
        45
    })?;
    let mut state = State {
        depth: i64::from(initial_depth),
        scale: if emc { 256.0 } else { 4.0 },
        temperature: f64::from(initial_temperature),
        seconds: 0,
        ceiling: None,
        ceiling_counter: 0,
        ndl: None,
        stop_time: None,
        in_deco: false,
    };
    let reader = Reader::new(profile);
    let size = if emc { 3usize } else { 2 };
    let mut cursor = 0usize;
    let mut cycle_low = 0u8;
    while cursor < profile.len() {
        let raw = reader.u8(cursor)?;
        if unclosed
            && (raw == 255 || raw == 0xa8 || state.seconds > 2 && matches!(raw, 0xe3 | 0xf3))
        {
            break;
        }
        if raw & 128 != 0 {
            let event_size = if matches!(raw, 0xab | 0xad) { 5 } else { 1 };
            reader.slice(cursor, event_size)?;
            parse_event(&reader, cursor, false, &mut state, dive)?;
            cursor = cursor.saturating_add(event_size);
            continue;
        }
        reader.slice(cursor, size)?;
        state.delta(raw, if emc { 64 } else { 1 })?;
        if state.seconds % 2 == 1 {
            state.temperature = f64::from(reader.u8(cursor.saturating_add(1))?) / 2.0 + 20.0;
        }
        if emc && context.emc_cycle == EmcCycle::Interpret {
            let value = reader.u8(cursor.saturating_add(2))?;
            let cycle = state.seconds % 24;
            if cycle == 20 || cycle == 22 {
                cycle_low = value;
            } else if cycle == 21 {
                let minutes = u32::from(u16::from_le_bytes([cycle_low, value])).saturating_add(1);
                if state.in_deco {
                    state.stop_time =
                        Some(Duration::from_secs(u64::from(minutes).saturating_mul(60)));
                } else {
                    state.ndl = Some(Duration::from_secs(u64::from(minutes).saturating_mul(60)));
                }
            } else if cycle == 23 && state.in_deco {
                dive.events.push(Event::new(
                    Duration::from_secs(state.seconds),
                    EventKind::Vendor {
                        code: 0x100,
                        value: u32::from(u16::from_le_bytes([cycle_low, value])).saturating_add(1),
                    },
                ));
            }
        }
        state.seconds = state.seconds.saturating_add(1);
        state.sample(dive)?;
        cursor = cursor.saturating_add(size);
    }
    Ok(())
}
fn parse_event(
    reader: &Reader<'_>,
    offset: usize,
    tm: bool,
    state: &mut State,
    dive: &mut Dive,
) -> Result<()> {
    let code = reader.u8(offset)?;
    let time = Duration::from_secs(state.seconds);
    match code {
        0xab | 0xad => {
            // A new obligation can start before C5; a trailing AD after D8 still
            // refers to the previous counter and must not subtract from zero.
            if code == 0xab && !state.in_deco && state.ceiling == Some(0) {
                state.ceiling_counter = 0;
            }
            state.ceiling_counter = if code == 0xab {
                state.ceiling_counter.checked_add(10)
            } else {
                state.ceiling_counter.checked_sub(10)
            }
            .ok_or_else(|| invalid("ceiling depth underflow/overflow"))?;
            state.ceiling = Some(state.ceiling_counter);
            state.stop_time = if tm {
                None
            } else {
                let minutes = reader.u16_le(offset.saturating_add(1))?;
                Some(Duration::from_secs(u64::from(minutes).saturating_mul(60)))
            };
        }
        0xc5 => {
            if !state.in_deco && state.ceiling == Some(0) {
                state.ceiling_counter = 0;
            }
            state.in_deco = true;
            state.ndl = None;
        }
        0xd8 => {
            state.in_deco = false;
            state.ceiling = Some(0);
            state.stop_time = None;
            state.ndl = None;
        }
        0xc7 => dive.mode = Some(DiveMode::Gauge),
        0xcd | 0xef | 0xf3 => {
            let gas = usize::from(code != 0xf3);
            if gas >= dive.gas_mixes.len() {
                return Err(invalid("event gas index"));
            }
            dive.events
                .push(Event::new(time, EventKind::GasSwitch { gas_mix: gas }));
        }
        _ => {}
    }
    dive.events.push(Event::new(
        time,
        EventKind::Vendor {
            code: u32::from(code),
            value: 0,
        },
    ));
    Ok(())
}

fn trim_surface_tail(profile: &[u8], emc: bool) -> Result<&[u8]> {
    let mut reachable = alloc::vec![false;profile.len().saturating_add(1)];
    *reachable
        .last_mut()
        .ok_or_else(|| invalid("surface tail buffer"))? = true;
    let reader = Reader::new(profile);
    let mut begin = profile.len();
    for position in (0..profile.len()).rev() {
        let code = reader.u8(position)?;
        let length = match (code, emc) {
            (0 | 3, false) => 17usize,
            (1 | 0x0b | 0x10, false) | (6 | 7 | 0x0a | 0x0b | 0x10, true) => 21,
            (2, false) => 18,
            (6..=0x0a | 0x0c..=0x0e, false) | (0 | 3 | 0x0f, true) => 19,
            (1, true) => 23,
            (2, true) => 20,
            _ => continue,
        };
        let end = position.saturating_add(length);
        if reachable.get(end) == Some(&true) {
            *reachable
                .get_mut(position)
                .ok_or_else(|| invalid("surface tail index"))? = true;
            begin = position;
        }
    }
    profile
        .get(..begin)
        .ok_or_else(|| invalid("surface tail boundary"))
}
