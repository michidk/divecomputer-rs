use super::{
    Record,
    shared::{self},
};
use crate::bytes::Reader;
use crate::civil::datetime;
use crate::error::invalid;
use crate::{
    Error, Result,
    checksum::CRC_16_IBM_3740,
    dive::{Dive, DiveMode, Event, EventKind},
    units::{Depth, Pressure, Temperature},
};
use alloc::string::ToString;
use core::time::Duration;
struct Layout {
    header: usize,
    count: usize,
    date: usize,
    duration: usize,
    rate: Option<usize>,
    max: usize,
    avg: Option<usize>,
    temp: usize,
    pressure: Option<usize>,
    gases: &'static [usize],
}
fn layout(v: u16, m: u8) -> Result<Layout> {
    if v > 5 {
        return Err(Error::Unsupported("Cressi Goa format"));
    }
    let old = v < 4;
    let l = match m {
        0 | 1 => Layout {
            header: match v {
                0 => 90,
                1..=3 => 92,
                4 => 82,
                _ => 83,
            },
            count: if v == 5 { 2 } else { 10 },
            date: if old { 12 } else { 4 },
            duration: if old { 20 } else { 11 },
            rate: if v == 4 { Some(2) } else { None },
            max: if old { 73 } else { 66 },
            avg: Some(if old { 75 } else { 68 }),
            temp: if old { 77 } else { 70 },
            pressure: Some(if old { 30 } else { 23 }),
            gases: match v {
                0..=2 => &[26, 28],
                3 => &[26, 28, 87],
                _ => &[17, 19, 21],
            },
        },
        2 => Layout {
            header: if v == 0 {
                34
            } else if old {
                38
            } else {
                27
            },
            count: if old { 10 } else { 2 },
            date: if old { 12 } else { 4 },
            duration: if old { 20 } else { 11 },
            rate: if old { None } else { Some(10) },
            max: if old { 23 } else { 15 },
            avg: None,
            temp: if old { 25 } else { 17 },
            pressure: None,
            gases: &[],
        },
        3 => Layout {
            header: if v == 0 {
                38
            } else if old {
                40
            } else {
                28
            },
            count: if old { 10 } else { 2 },
            date: if old { 12 } else { 4 },
            duration: if old { 20 } else { 11 },
            rate: if old { None } else { Some(10) },
            max: if old { 24 } else { 15 },
            avg: Some(if old { 26 } else { 17 }),
            temp: if old { 28 } else { 19 },
            pressure: Some(if old { 22 } else { 13 }),
            gases: &[],
        },
        5 if v == 4 => Layout {
            header: 28,
            count: 2,
            date: 4,
            duration: 22,
            rate: Some(10),
            max: 16,
            avg: None,
            temp: 18,
            pressure: None,
            gases: &[],
        },
        _ => return Err(Error::Unsupported("Cressi Goa mode/version")),
    };
    Ok(l)
}
/// Parses a context-bearing Goa record and checks its header CRC, sample count and gases.
/// Ambiguous old freedive duration and signed temperatures remain only in raw data.
///
/// # Errors
///
/// Returns unsupported for unknown layouts, or a protocol error for invalid lengths, checksums, dates or sample fields.
pub fn parse(record: &Record) -> Result<Dive> {
    let identity = &record.identity;
    let mode = record.entry.mode;
    let v = identity.format;
    let l = layout(v, mode)?;
    let data = record.dive.data();
    let header = Reader::new(data).slice(0, l.header)?;
    if CRC_16_IBM_3740.checksum(Reader::new(header).slice(0, l.header - 2)?)
        != Reader::new(header).u16_le(l.header - 2)?
    {
        return Err(invalid("Goa log header CRC"));
    }
    if Reader::new(data).u16_le(0)? != record.entry.number
        || Reader::new(data).slice(l.date, 6)? != record.entry.fingerprint
        || record.dive.fingerprint() != record.entry.fingerprint
    {
        return Err(invalid("Goa record context mismatch"));
    }
    let count = usize::from(Reader::new(data).u16_le(l.count)?);
    let sample_bytes = count
        .checked_mul(2)
        .ok_or_else(|| invalid("sample size overflow"))?;
    let expected = l.header + sample_bytes + if mode == 5 { 13 } else { 0 };
    if data.len() != expected {
        return Err(invalid("Goa record length/sample count"));
    }
    let mut dive = Dive::default();
    dive.device.brand = Some("Cressi".to_string());
    dive.device.model = Some(identity.model_name()?.to_string());
    dive.device.serial = Some(identity.serial.to_string());
    dive.device.firmware = Some(identity.firmware.to_string());
    dive.number = Some(u32::from(record.entry.number));
    dive.mode = Some(match mode {
        0 | 1 => DiveMode::OpenCircuit,
        3 => DiveMode::Gauge,
        _ => DiveMode::Freedive,
    });
    dive.start = Some(datetime(
        Reader::new(data).u16_le(l.date)?,
        Reader::new(data).u8(l.date + 2)?,
        Reader::new(data).u8(l.date + 3)?,
        Reader::new(data).u8(l.date + 4)?,
        Reader::new(data).u8(l.date + 5)?,
        0,
    )?);
    if !(mode == 2 && v < 4) {
        dive.duration = Some(Duration::from_secs(u64::from(
            Reader::new(data).u16_le(l.duration)?,
        )));
    }
    dive.max_depth = Some(Depth::from_metres(
        f64::from(Reader::new(data).u16_le(l.max)?) / 10.0,
    ));
    if let Some(at) = l.avg {
        dive.avg_depth = Some(Depth::from_metres(
            f64::from(Reader::new(data).u16_le(at)?) / 10.0,
        ));
    }
    // Header temperature is unsigned in the main table but sign is disputed.
    // Preserve it in raw bytes rather than silently selecting a sign convention.
    let _raw_temperature = Reader::new(data).u16_le(l.temp)?;
    if let Some(at) = l.pressure {
        dive.surface_pressure = Some(Pressure::from_millibar(f64::from(
            Reader::new(data).u16_le(at)?,
        )));
    }
    for at in l.gases {
        let oxygen = Reader::new(data).u8(at + 1)?;
        if oxygen == 0 {
            break;
        }
        dive.gas_mixes.push(shared::gas(oxygen)?);
    }
    parse_samples(&mut dive, data, &l, v, mode, sample_bytes)?;
    Ok(dive)
}

fn parse_samples(
    dive: &mut Dive,
    data: &[u8],
    l: &Layout,
    v: u16,
    mode: u8,
    sample_bytes: usize,
) -> Result<()> {
    let interval = if let Some(at) = l.rate {
        match Reader::new(data).u8(at)? {
            1 => 500,
            2 => 1000,
            3 => 2000,
            4 => 5000,
            _ => return Err(invalid("Goa sample-rate index")),
        }
    } else if mode == 2 {
        2000
    } else {
        5000
    };
    let mut elapsed = 0u64;
    let mut previous = None;
    let mut temperature = None;
    for raw in Reader::new(data)
        .slice(l.header, sample_bytes)?
        .chunks_exact(2)
    {
        let w = Reader::new(raw).u16_le(0)?;
        let kind = w & 3;
        let value = w >> 2;
        if kind == 3 {
            temperature = Some(value);
            continue;
        }
        let (depth, advance, gas) = match kind {
            0 => (
                value & 0x7ff,
                interval,
                if matches!(mode, 0 | 1) {
                    Some(usize::from((value >> 11) & if v < 3 { 1 } else { 3 }))
                } else {
                    None
                },
            ),
            1 => (value & if v < 4 { 0x7ff } else { 0xfff }, interval, None),
            2 => (0, u64::from(value) * 1000, None),
            _ => return Err(invalid("sample type")),
        };
        elapsed = elapsed
            .checked_add(advance)
            .ok_or_else(|| invalid("sample time overflow"))?;
        let t = Duration::from_millis(elapsed);
        shared::sample(dive, t, depth);
        // Temperature words with the high sign bit clear agree in both references.
        if let (Some(raw), Some(sample)) = (
            temperature.take().filter(|raw| raw & 0x2000 == 0),
            dive.samples.last_mut(),
        ) {
            sample.temperature = Some(Temperature::from_celsius(f64::from(raw) / 10.0));
        }
        if let Some(gas) = gas {
            if gas >= dive.gas_mixes.len() {
                return Err(invalid("Goa gas index"));
            }
            if previous != Some(gas) {
                dive.events
                    .push(Event::new(t, EventKind::GasSwitch { gas_mix: gas }));
                previous = Some(gas);
            }
        }
    }
    Ok(())
}
