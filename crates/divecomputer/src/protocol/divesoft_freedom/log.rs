use super::{Reader, Result};
use crate::error::invalid;
use crate::{
    checksum::CRC_16_MODBUS,
    dive::{
        Deco, DecoModel, Dive, DiveMode, Event, EventKind, GasMix, GasUsage, Location, Salinity,
        Sample,
    },
    units::{Depth, GasFraction, Pressure, Temperature},
};
use alloc::format;
use core::time::Duration;
mod tanks;

/// Explicit interpretation of disputed primary-point bytes 12..15.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum PointTail {
    /// Leave the disputed ceiling/setpoint fields absent and retain them as a vendor event.
    Preserve,
    /// Interpret bytes 12..13 as centimetre ceiling and byte 15 as 0.01-bar setpoint.
    CeilingSetpoint,
}
pub(super) fn header(data: &[u8]) -> Result<(usize, usize)> {
    let r = Reader::new(data);
    let width: usize = match r.slice(0, 4)? {
        b"DivE" => 32,
        b"DiVE" => 64,
        _ => return Err(invalid("DLF signature")),
    };
    if CRC_16_MODBUS.checksum(r.slice(6, width.saturating_sub(6))?) != r.u16_le(4)? {
        return Err(invalid("header CRC"));
    }
    let count = if width == 32 {
        r.u32_le(16)? & 0x3ffff
    } else {
        r.u32_le(20)?
    };
    Ok((
        width,
        usize::try_from(count).map_err(|_| invalid("record count"))?,
    ))
}
fn mode(value: u8) -> Option<DiveMode> {
    match value {
        1 => Some(DiveMode::OpenCircuit),
        2 | 3 | 8 => Some(DiveMode::ClosedCircuit),
        4 => Some(DiveMode::Freedive),
        5 => Some(DiveMode::Gauge),
        6 | 7 => Some(DiveMode::SemiClosed),
        _ => None,
    }
}
fn signed10(value: u32) -> i32 {
    let value = i32::try_from(value & 1023).unwrap_or(0);
    if value & 512 != 0 {
        value.saturating_sub(1024)
    } else {
        value
    }
}
fn gas(dive: &mut Dive, oxygen: u8, helium: u8, usage: GasUsage) -> Result<usize> {
    if u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
        return Err(invalid("gas fractions"));
    }
    let mix = GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(f64::from(helium)),
        Some(usage),
    );
    if let Some(index) = dive.gas_mixes.iter().position(|existing| *existing == mix) {
        return Ok(index);
    }
    let index = dive.gas_mixes.len();
    dive.gas_mixes.push(mix);
    Ok(index)
}
fn summary(data: &[u8], width: usize) -> Result<Dive> {
    let r = Reader::new(data);
    let mut dive = Dive::default();
    let raw = r.u32_le(12)?;
    let offset = if width == 64 {
        i32::from(i16::from_le_bytes(r.field(40)?)).saturating_mul(60)
    } else {
        0
    };
    if width == 64 {
        jiff::tz::Offset::from_seconds(offset).map_err(|_| invalid("UTC offset"))?;
        dive.utc_offset = Some(offset);
    }
    let epoch = jiff::civil::DateTime::new(2000, 1, 1, 0, 0, 0, 0).map_err(|_| invalid("epoch"))?;
    dive.start = Some(
        epoch
            .checked_add(
                jiff::Span::new()
                    .seconds(i64::from(r.u32_le(8)?).saturating_add(i64::from(offset))),
            )
            .map_err(|_| invalid("start time"))?,
    );
    dive.duration = Some(Duration::from_secs(u64::from(if width == 32 {
        raw & 0x1ffff
    } else {
        raw
    })));
    let model_mode = if width == 32 {
        u8::try_from((raw >> 27) & 7).map_err(|_| invalid("mode"))?
    } else {
        r.u8(18)?
    };
    dive.mode = mode(model_mode);
    let temperature = if width == 32 {
        f64::from(signed10(r.u32_le(16)? >> 18))
    } else {
        f64::from(i16::from_le_bytes(r.field(24)?))
    };
    dive.min_temperature = Some(Temperature::from_celsius(temperature / 10.0));
    dive.max_depth = Some(Depth::from_metres(
        f64::from(r.u16_le(if width == 32 { 20 } else { 28 })?) / 100.0,
    ));
    dive.surface_pressure = Some(Pressure::from_bar(
        f64::from(r.u16_le(if width == 32 { 24 } else { 32 })?) / 10000.0,
    ));
    if width == 64 {
        dive.avg_depth = Some(Depth::from_metres(f64::from(r.u16_le(38)?) / 100.0));
        dive.device.serial = Some(
            core::str::from_utf8(r.slice(52, 12)?)
                .map_err(|_| invalid("serial ASCII"))?
                .trim_end_matches('\0')
                .into(),
        );
    }
    dive.device.brand = Some("Divesoft".into());
    Ok(dive)
}
fn point(bytes: &[u8], time: Duration, id: u32, tail: PointTail) -> Result<Sample> {
    let r = Reader::new(bytes);
    let mut sample = Sample::default();
    sample.time = time;
    sample.depth = Some(Depth::from_metres(f64::from(r.u16_le(4)?) / 100.0));
    let ppo2 = r.u16_le(6)?;
    if ppo2 != 0 {
        sample.ppo2 = Some(Pressure::from_bar(f64::from(ppo2) / 10000.0));
    }
    if matches!(id, 0 | 1023) {
        let word = r.u32_le(8)?;
        sample.temperature = Some(Temperature::from_celsius(
            f64::from(signed10(word >> 20)) / 10.0,
        ));
        sample.time_to_surface = Some(Duration::from_secs(
            u64::from((word >> 10) & 1023).saturating_mul(60),
        ));
        sample.deco = Some(Deco::Ndl {
            time: Duration::from_secs(u64::from(word & 1023).saturating_mul(60)),
        });
        if matches!(tail, PointTail::CeilingSetpoint) {
            let ceiling = r.u16_le(12)?;
            sample.ceiling = Some(Depth::from_metres(f64::from(ceiling) / 100.0));
            if ceiling != 0 {
                sample.deco = None;
            }
            let setpoint = r.u8(15)?;
            if setpoint != 0 {
                sample.setpoint = Some(Pressure::from_bar(f64::from(setpoint) / 100.0));
            }
        }
    }
    Ok(sample)
}
/// Validates a complete DLF file and maps established header, point, gas, settings,
/// sensor and event fields. Unknown records remain vendor events; callers retain raw bytes.
///
/// # Errors
/// Rejects CRC/length errors, invalid gases/dates and backward time jumps over five seconds.
pub fn parse(data: &[u8], tail: PointTail) -> Result<Dive> {
    let (width, count) = header(data)?;
    let length = width
        .checked_add(
            count
                .checked_mul(16)
                .ok_or_else(|| invalid("record length"))?,
        )
        .ok_or_else(|| invalid("record length"))?;
    if data.len() != length {
        return Err(invalid("file size"));
    }
    let mut dive = summary(data, width)?;
    let tanks = tanks::prepare(&mut dive, data, width)?;
    if width == 32
        && matches!(
            dive.mode,
            Some(DiveMode::ClosedCircuit | DiveMode::SemiClosed)
        )
    {
        let header = Reader::new(data);
        gas(&mut dive, header.u8(26)?, header.u8(27)?, GasUsage::Diluent)?;
    }
    let mut calibration = [0u16; 4];
    records(data, width, |r, class, id, time| {
        match class {
            0 => {
                dive.samples.push(point(r.slice(0, 16)?, time, id, tail)?);
                if matches!(tail, PointTail::Preserve) && matches!(id, 0 | 1023) {
                    dive.events.push(Event::new(
                        time,
                        EventKind::Vendor {
                            code: 0x10000,
                            value: r.u32_le(12)?,
                        },
                    ));
                }
            }
            1..=5 | 9 => event(&mut dive, r, time)?,
            6 => configuration(&mut dive, r, id, &mut calibration)?,
            7 if id == 7 => tanks.pressures(&mut dive, r, time)?,
            7 => measurement(&mut dive, r, id, time, calibration)?,
            _ => dive.events.push(Event::new(
                time,
                EventKind::Vendor {
                    code: class.saturating_mul(1024).saturating_add(id),
                    value: r.u32_le(4)?,
                },
            )),
        }
        Ok(())
    })?;
    Ok(dive)
}
// Apply the same padding and timestamp policy to configuration and sample passes.
fn records(
    data: &[u8],
    width: usize,
    mut visit: impl FnMut(Reader<'_>, u32, u32, Duration) -> Result<()>,
) -> Result<()> {
    let mut latest = 0u32;
    for bytes in data
        .get(width..)
        .ok_or_else(|| invalid("record offset"))?
        .as_chunks::<16>()
        .0
    {
        if bytes.iter().all(|byte| *byte == 255) {
            continue;
        }
        let r = Reader::new(bytes);
        let word = r.u32_le(0)?;
        let seconds = (word >> 4) & 0x1ffff;
        if seconds < latest {
            if latest.saturating_sub(seconds) > 5 {
                return Err(invalid("backward record time"));
            }
            continue;
        }
        latest = seconds;
        visit(
            r,
            word & 15,
            (word >> 21) & 1023,
            Duration::from_secs(u64::from(seconds)),
        )?;
    }
    Ok(())
}
fn event(dive: &mut Dive, r: Reader<'_>, time: Duration) -> Result<()> {
    let code = r.u16_le(4)?;
    let kind = match code {
        5 | 23 | 24 => {
            let usage = if code == 23 || (code == 24 && matches!(r.u8(8)?, 2 | 3 | 6 | 7 | 8)) {
                GasUsage::Diluent
            } else {
                GasUsage::OpenCircuit
            };
            if code == 24 {
                dive.mode = mode(r.u8(8)?);
            }
            EventKind::GasSwitch {
                gas_mix: gas(dive, r.u8(6)?, r.u8(7)?, usage)?,
            }
        }
        26 => EventKind::Bookmark { heading: None },
        55 => {
            let heading = r.u16_le(8)?;
            EventKind::Bookmark {
                heading: if heading & 0x8000 == 0 {
                    Some(u32::from(heading))
                } else {
                    None
                },
            }
        }
        1 | 2 | 30 => {
            let mut sample = Sample::default();
            sample.time = time;
            if code == 30 {
                sample.cns = Some(f64::from(r.u16_le(6)?));
            } else {
                sample.setpoint = Some(Pressure::from_bar(f64::from(r.u8(6)?) / 100.0));
            }
            dive.samples.push(sample);
            return Ok(());
        }
        _ => EventKind::Vendor {
            code: u32::from(code),
            value: r.u32_le(6)?,
        },
    };
    dive.events.push(Event::new(time, kind));
    Ok(())
}
fn configuration(
    dive: &mut Dive,
    r: Reader<'_>,
    id: u32,
    calibration: &mut [u16; 4],
) -> Result<()> {
    match id {
        2 => {
            for (index, factor) in calibration.iter_mut().enumerate() {
                *factor = r.u16_le(4usize.saturating_add(index.saturating_mul(2)))?;
            }
        }
        3 => {
            dive.device.serial = Some(
                core::str::from_utf8(r.slice(4, 12)?)
                    .map_err(|_| invalid("serial ASCII"))?
                    .trim_end_matches('\0')
                    .into(),
            );
        }
        4 => {
            let flags = r.u16_le(4)?;
            dive.salinity = Some(if flags & 2 != 0 {
                Salinity::Salt
            } else {
                Salinity::Fresh
            });
            dive.water_density = Some(if flags & 2 != 0 { 1028.0 } else { 1000.0 });
            if flags & 32 == 0 {
                let low = r.u8(8)?;
                let high = r.u8(9)?;
                if low > 100 || high > 100 {
                    return Err(invalid("gradient factors"));
                }
                dive.deco_model = Some(DecoModel::Buhlmann {
                    gf_low: low,
                    gf_high: high,
                });
            }
        }
        5 => {
            dive.device.model = Some(format!("Freedom/Liberty {}", r.u8(4)?));
            dive.device.firmware = Some(format!("{}.{}.{}", r.u8(7)?, r.u8(8)?, r.u8(9)?));
        }
        _ => {}
    }
    Ok(())
}
fn measurement(
    dive: &mut Dive,
    r: Reader<'_>,
    id: u32,
    time: Duration,
    calibration: [u16; 4],
) -> Result<()> {
    if id == 4 {
        let latitude = f64::from(i32::from_le_bytes(r.field(4)?)) / 1e6;
        let longitude = f64::from(i32::from_le_bytes(r.field(8)?)) / 1e6;
        if latitude.abs() > 90.0 || longitude.abs() > 180.0 {
            return Err(invalid("coordinates"));
        }
        dive.location = Some(Location::new(latitude, longitude));
        return Ok(());
    }
    if matches!(id, 0 | 3) {
        let mut sample = Sample::default();
        sample.time = time;
        for (index, factor) in calibration.iter().enumerate() {
            let raw = r.u16_le(4usize.saturating_add(index.saturating_mul(2)))?;
            let state = if id == 3 {
                r.u8(12usize.saturating_add(index))?
            } else {
                0
            };
            sample.ppo2_sensors.push(
                if raw == 0 || raw == 65535 || matches!(state, 4 | 8) || (id == 3 && *factor == 0) {
                    None
                } else {
                    Some(Pressure::from_bar(if id == 0 {
                        f64::from(raw) / 10000.0
                    } else {
                        f64::from(raw) * f64::from(*factor) / 10_000_000.0
                    }))
                },
            );
        }
        dive.samples.push(sample);
    } else {
        dive.events.push(Event::new(
            time,
            EventKind::Vendor {
                code: 0x70000u32.saturating_add(id),
                value: r.u32_le(4)?,
            },
        ));
    }
    Ok(())
}
