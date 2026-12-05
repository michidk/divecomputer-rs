use super::invalid;
use alloc::{format, string::String, vec::Vec};
use core::{str::FromStr, time::Duration};
use divecomputer_core::{
    Result,
    dive::{Dive, DiveMode, Event, EventKind, GasMix, RawDive, Sample},
    units::{Depth, GasFraction, Temperature},
};
fn integer<T: FromStr>(text: &str) -> Result<T> {
    text.trim()
        .parse()
        .map_err(|_| invalid("invalid decimal field"))
}
fn fields<const N: usize>(text: &str) -> Result<[&str; N]> {
    let mut output = [""; N];
    let mut parts = text.split(',');
    for field in &mut output {
        *field = parts.next().ok_or_else(|| invalid("missing comma field"))?;
    }
    if parts.next().is_some() {
        return Err(invalid("extra comma field"));
    }
    Ok(output)
}
fn lines(data: &[u8]) -> Result<impl Iterator<Item = &str>> {
    Ok(core::str::from_utf8(data)
        .map_err(|_| invalid("non-UTF8 dive text"))?
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty()))
}
pub(super) fn summary(data: &[u8]) -> Result<(u32, u64)> {
    let line = lines(data)?
        .find_map(|line| line.strip_prefix("dive "))
        .ok_or_else(|| invalid("missing dive line"))?;
    let [number, _, _, timestamp] = fields(line)?;
    Ok((integer(number)?, integer(timestamp)?))
}
/// Splits a text log into complete raw dive blocks, preserving each format declaration.
/// Fingerprints are the start timestamp as an eight-byte big-endian integer.
/// Only CR/LF/space padding is removed; unknown padding bytes are rejected.
///
/// # Errors
/// Rejects nested or incomplete blocks, unknown text and unsupported declarations.
pub fn extract(data: &[u8]) -> Result<Vec<RawDive>> {
    let mut prefix = String::new();
    let mut current: Option<String> = None;
    let mut output = Vec::new();
    let mut ended = false;
    for line in lines(data)? {
        if ended {
            return Err(invalid("text after endlog"));
        }
        if line.starts_with("divelog ") {
            if current.is_some() {
                return Err(invalid("declaration inside dive"));
            }
            interval(line)?;
            prefix = format!("{line}\n");
        } else if line.starts_with("dive ") {
            if current.is_some() {
                return Err(invalid("nested dive block"));
            }
            current = Some(format!("{prefix}{line}\n"));
        } else if line.starts_with("enddive ") {
            let mut raw = current
                .take()
                .ok_or_else(|| invalid("enddive without dive"))?;
            raw.push_str(line);
            raw.push('\n');
            let (_, timestamp) = summary(raw.as_bytes())?;
            output.push(RawDive::new(
                timestamp.to_be_bytes().to_vec(),
                raw.into_bytes(),
            ));
        } else if line == "endlog" {
            if current.is_some() {
                return Err(invalid("unfinished dive block"));
            }
            ended = true;
        } else {
            let raw = current
                .as_mut()
                .ok_or_else(|| invalid("sample outside dive"))?;
            raw.push_str(line);
            raw.push('\n');
        }
    }
    if current.is_some() {
        return Err(invalid("missing enddive"));
    }
    Ok(output)
}
fn interval(line: &str) -> Result<u64> {
    let value = line
        .strip_prefix("divelog v1,")
        .and_then(|v| v.strip_suffix("s/sample"))
        .ok_or_else(|| invalid("unsupported log declaration"))?;
    let value = integer(value)?;
    if value == 0 {
        return Err(invalid("zero sample interval"));
    }
    Ok(value)
}
fn add_sample(
    dive: &mut Dive,
    elapsed: &mut u64,
    interval: u64,
    depth: u32,
    temperature: Option<i32>,
    events: u32,
    max_samples: usize,
) -> Result<()> {
    if dive.samples.len() >= max_samples {
        return Err(invalid("sample expansion limit"));
    }
    *elapsed = elapsed
        .checked_add(interval)
        .ok_or_else(|| invalid("sample time overflow"))?;
    let mut sample = Sample::default();
    sample.time = Duration::from_secs(*elapsed);
    sample.depth = Some(Depth::from_metres(f64::from(depth) / 100.0));
    sample.temperature = temperature.map(|t| Temperature::from_celsius(f64::from(t)));
    if events != 0 {
        dive.events.push(Event::new(
            sample.time,
            EventKind::Vendor {
                code: events,
                value: 0,
            },
        ));
    }
    dive.samples.push(sample);
    Ok(())
}
/// Parses exactly one dive with a host limit on expanded samples.
/// The device's epoch is decoded as local wall time. Continuations add surface samples
/// before the resumed depth. Unknown event bits remain vendor event masks.
///
/// # Errors
/// Rejects malformed text/state, invalid modes/gases/dates, time overflow and expansion
/// beyond `max_samples`, including excessive surface-continuation durations.
pub fn parse(data: &[u8], max_samples: usize) -> Result<Dive> {
    let mut dive = Dive::default();
    dive.device.brand = Some("Oceans".into());
    dive.device.model = Some("S1".into());
    let mut sample_interval = 10u64;
    let mut elapsed = 0u64;
    let mut started = false;
    let mut finished = false;
    for line in lines(data)? {
        if line.starts_with("divelog ") {
            if started {
                return Err(invalid("late log declaration"));
            }
            sample_interval = interval(line)?;
        } else if let Some(header) = line.strip_prefix("dive ") {
            if started {
                return Err(invalid("multiple dive blocks"));
            }
            started = true;
            parse_header(header, &mut dive)?;
        } else if let Some(footer) = line.strip_prefix("enddive ") {
            if !started || finished {
                return Err(invalid("unexpected footer"));
            }
            let [max_depth, duration] = fields(footer)?;
            dive.max_depth = Some(Depth::from_metres(
                f64::from(integer::<u32>(max_depth)?) / 100.0,
            ));
            dive.duration = Some(Duration::from_secs(integer(duration)?));
            finished = true;
        } else if line == "endlog" {
            if !finished {
                return Err(invalid("incomplete dive before endlog"));
            }
        } else {
            if !started || finished {
                return Err(invalid("sample outside dive"));
            }
            if let Some(resume) = line.strip_prefix("continue ") {
                let [depth, seconds] = fields(resume)?;
                let count = integer::<u64>(seconds)?
                    .checked_div(sample_interval)
                    .ok_or_else(|| invalid("zero interval"))?;
                if usize::try_from(count)
                    .ok()
                    .and_then(|n| n.checked_add(dive.samples.len()))
                    .is_none_or(|n| n >= max_samples)
                {
                    return Err(invalid("surface expansion limit"));
                }
                for _ in 0..count {
                    add_sample(
                        &mut dive,
                        &mut elapsed,
                        sample_interval,
                        0,
                        None,
                        0,
                        max_samples,
                    )?;
                }
                add_sample(
                    &mut dive,
                    &mut elapsed,
                    sample_interval,
                    integer(depth)?,
                    None,
                    0,
                    max_samples,
                )?;
            } else {
                let [depth, temperature, events] = fields(line)?;
                add_sample(
                    &mut dive,
                    &mut elapsed,
                    sample_interval,
                    integer(depth)?,
                    Some(integer(temperature)?),
                    integer(events)?,
                    max_samples,
                )?;
            }
        }
    }
    if !started || !finished {
        return Err(invalid("incomplete dive"));
    }
    Ok(dive)
}

fn parse_header(header: &str, dive: &mut Dive) -> Result<()> {
    let [number, mode, oxygen, timestamp] = fields(header)?;
    dive.number = Some(integer(number)?);
    dive.mode = Some(match integer::<u8>(mode)? {
        0 => DiveMode::OpenCircuit,
        1 => DiveMode::Freedive,
        _ => return Err(invalid("mode")),
    });
    let oxygen = integer::<u8>(oxygen)?;
    if oxygen > 100 {
        return Err(invalid("oxygen percent"));
    }
    dive.gas_mixes.push(GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(0.0),
        None,
    ));
    let seconds =
        i64::try_from(integer::<u64>(timestamp)?).map_err(|_| invalid("timestamp range"))?;
    dive.start = Some(
        jiff::civil::date(1970, 1, 1)
            .at(0, 0, 0, 0)
            .checked_add(jiff::Span::new().seconds(seconds))
            .map_err(|_| invalid("calendar range"))?,
    );

    Ok(())
}
