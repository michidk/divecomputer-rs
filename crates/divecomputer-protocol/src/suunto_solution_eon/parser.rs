//! Delta-depth profiles, with explicit Eon versus Spyder date encoding.
use super::{
    Model,
    shared::{byte, bytes, date, invalid},
};
use alloc::string::String;
use core::time::Duration;
use divecomputer_core::{
    Result,
    dive::{Dive, DiveMode, Event, EventKind, GasMix, Sample, Tank},
    units::{Depth, GasFraction, Pressure, Temperature},
};
/// Parses a chronological Solution or Eon record without inferring a time zone.
/// # Errors
/// Rejects missing terminators/trailers, invalid dates/gas, negative depths,
/// forbidden ring markers and truncated extended deltas.
pub fn parse(model: Model, data: &[u8]) -> Result<Dive> {
    parse_legacy(data, model == Model::Solution, false, false)
}
#[derive(Clone, Copy)]
struct Layout {
    solution: bool,
    spyder: bool,
    vyper: bool,
}
pub(crate) fn parse_legacy(data: &[u8], solution: bool, spyder: bool, vyper: bool) -> Result<Dive> {
    let layout = Layout {
        solution,
        spyder,
        vyper,
    };
    let (mut dive, nitrox, interval, header) = parse_header(data, layout)?;
    let (cursor, elapsed) = parse_profile(data, header, interval, layout, &mut dive)?;
    parse_trailer(data, cursor, elapsed, layout, nitrox, &mut dive)?;
    Ok(dive)
}
fn parse_header(data: &[u8], layout: Layout) -> Result<(Dive, bool, u64, usize)> {
    let Layout {
        solution,
        spyder,
        vyper,
    } = layout;
    let header = if solution {
        3
    } else if vyper {
        14
    } else {
        11
    };
    bytes(data, 0, header)?;
    let interval = if solution {
        180
    } else {
        u64::from(byte(data, 3)?)
    };
    if interval == 0 {
        return Err(invalid("zero profile interval"));
    }
    let mut dive = Dive::default();
    dive.device.brand = Some(String::from("Suunto"));
    dive.mode = Some(if vyper && byte(data, 4)? & 0x40 != 0 {
        DiveMode::Gauge
    } else {
        DiveMode::OpenCircuit
    });
    let nitrox = !solution && !spyder && !vyper && byte(data, 4)? & 0x80 != 0;
    let oxygen = if solution || spyder {
        21
    } else if vyper {
        match byte(data, 6)? {
            0 => 21,
            n => n,
        }
    } else if nitrox {
        byte(data, 5)?
    } else {
        21
    };
    if dive.mode != Some(DiveMode::Gauge) {
        dive.gas_mixes.push(gas(oxygen)?);
    }
    if !solution {
        let offset = if vyper { 9 } else { 6 };
        let fp = bytes(data, offset, 5)?;
        let mut values = [0u8; 5];
        for (dst, src) in values.iter_mut().zip(fp) {
            *dst = if spyder || vyper { *src } else { bcd(*src)? };
        }
        let [year, month, day, hour, minute] = values;
        let cutoff = if spyder || vyper { 90 } else { 85 };
        dive.start = Some(date(
            if year < cutoff { 2000 } else { 1900 } + u16::from(year),
            month,
            day,
            hour,
            minute,
            0,
        )?);
    }
    Ok((dive, nitrox, interval, header))
}
fn parse_profile(
    data: &[u8],
    header: usize,
    interval: u64,
    layout: Layout,
    dive: &mut Dive,
) -> Result<(usize, u64)> {
    let Layout {
        solution, vyper, ..
    } = layout;
    let mut cursor = header;
    let mut depth = 0i32;
    let mut elapsed = 0u64;
    loop {
        let b = byte(data, cursor)?;
        cursor += 1;
        if b == 0x80 {
            break;
        }
        if b == 0x82 {
            return Err(invalid("ring marker inside profile"));
        }
        if vyper && b == 0x87 {
            let oxygen = byte(data, cursor)?;
            cursor += 1;
            if dive.mode == Some(DiveMode::Gauge) {
                return Err(invalid("gas change in gauge profile"));
            }
            let mix = gas(oxygen)?;
            let idx = if let Some(i) = dive.gas_mixes.iter().position(|g| *g == mix) {
                i
            } else {
                if dive.gas_mixes.len() >= 3 {
                    return Err(invalid("too many Vyper mixes"));
                }
                dive.gas_mixes.push(mix);
                dive.gas_mixes.len() - 1
            };
            dive.events.push(Event::new(
                Duration::from_secs(elapsed),
                EventKind::GasSwitch { gas_mix: idx },
            ));
            continue;
        }
        let event = if solution {
            matches!(b, 0x7e | 0x7f | 0x81)
        } else if vyper {
            (0x79..=0x86).contains(&b)
        } else {
            matches!(b, 0x7d..=0x7f | 0x81)
        };
        if event {
            dive.events.push(Event::new(
                Duration::from_secs(elapsed),
                if vyper && b == 0x7c {
                    EventKind::Bookmark { heading: None }
                } else {
                    EventKind::Vendor {
                        code: u32::from(b),
                        value: 0,
                    }
                },
            ));
            continue;
        }
        let mut delta = i32::from(i8::from_ne_bytes([b]));
        if solution && matches!(b, 0x7d | 0x83) {
            delta += i32::from(i8::from_ne_bytes([byte(data, cursor)?]));
            cursor += 1;
        }
        depth = depth
            .checked_add(delta)
            .ok_or_else(|| invalid("depth overflow"))?;
        if depth < 0 {
            return Err(invalid("negative depth"));
        }
        elapsed = elapsed
            .checked_add(interval)
            .ok_or_else(|| invalid("profile time overflow"))?;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(elapsed);
        sample.depth = Some(Depth::from_feet(f64::from(depth)));
        dive.samples.push(sample);
    }
    Ok((cursor, elapsed))
}
fn parse_trailer(
    data: &[u8],
    cursor: usize,
    mut elapsed: u64,
    layout: Layout,
    nitrox: bool,
    dive: &mut Dive,
) -> Result<()> {
    let Layout {
        solution,
        spyder,
        vyper,
    } = layout;
    let trailer = if solution {
        1
    } else if vyper {
        4
    } else {
        2
    };
    if bytes(data, cursor, trailer)?.len() + cursor != data.len() {
        return Err(invalid("trailing bytes after dive trailer"));
    }
    if solution {
        elapsed = elapsed
            .checked_add(u64::from(byte(data, cursor)?) * 60)
            .ok_or_else(|| invalid("duration overflow"))?;
    } else {
        let t = byte(data, cursor)?;
        dive.min_temperature = Some(Temperature::from_celsius(if spyder || vyper {
            f64::from(i8::from_ne_bytes([t]))
        } else {
            f64::from(t) - 40.0
        }));
        if !nitrox {
            let start = byte(data, 5)?;
            let end = byte(data, cursor + if vyper { 2 } else { 1 })?;
            if start != 0 || end != 0 {
                let mut tank = Tank::default();
                tank.gas_mix = if dive.gas_mixes.is_empty() {
                    None
                } else {
                    Some(0)
                };
                tank.begin_pressure =
                    (start != 0).then(|| Pressure::from_bar(f64::from(start) * 2.0));
                tank.end_pressure = (end != 0).then(|| Pressure::from_bar(f64::from(end) * 2.0));
                dive.tanks.push(tank);
            }
        }
    }
    dive.duration = Some(Duration::from_secs(elapsed));
    Ok(())
}
fn bcd(b: u8) -> Result<u8> {
    if b >> 4 > 9 || b & 15 > 9 {
        return Err(invalid("nondecimal BCD"));
    }
    Ok((b >> 4) * 10 + (b & 15))
}
pub(crate) fn gas(o: u8) -> Result<GasMix> {
    if !(1..=100).contains(&o) {
        return Err(invalid("oxygen percentage"));
    }
    Ok(GasMix::new(
        GasFraction::from_percent(f64::from(o)),
        GasFraction::from_percent(0.0),
        None,
    ))
}
