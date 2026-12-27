use crate::error::invalid;
use crate::{
    Result,
    bytes::Reader,
    dive::{Dive, DiveMode, Event, EventKind, GasMix, Sample},
    units::{Depth, GasFraction, Pressure, Temperature},
};
use core::time::Duration;
/// Parses a version-zero 94-byte header followed by four-byte samples.
/// Calendar values retain the diver's local wall time. Gas fractions are percentages.
///
/// # Errors
/// Rejects unknown versions, lengths, modes, density codes, impossible gases and dates.
pub fn parse(data: &[u8]) -> Result<Dive> {
    let r = Reader::new(data);
    let count = usize::from(r.u16_le(0x5c)?);
    if r.u8(0)? != 0 || data.len() != count.saturating_mul(4).saturating_add(94) {
        return Err(invalid("record version or length"));
    }
    let density = match r.u8(0x23)? {
        0 => 1000.0,
        1 => 1020.0,
        2 => 1030.0,
        _ => return Err(invalid("density code")),
    };
    let surface = f64::from(r.u16_le(0x1e)?);
    if surface <= 0.0 {
        return Err(invalid("surface pressure"));
    }
    let depth = |offset| -> Result<Depth> {
        Ok(Depth::from_metres(
            ((f64::from(r.u16_le(offset)?) - surface) * 100.0 / (density * 9.80665)).max(0.0),
        ))
    };
    let begin = r.u32_le(0x2d)?;
    let end = r.u32_le(0x39)?;
    let mut dive = Dive::default();
    dive.duration = Some(Duration::from_secs(u64::from(
        end.checked_sub(begin)
            .ok_or_else(|| invalid("end before start"))?,
    )));
    dive.start = Some(
        jiff::civil::date(2000, 1, 1)
            .at(0, 0, 0, 0)
            .checked_add(jiff::Span::new().seconds(i64::from(begin)))
            .map_err(|_| invalid("calendar range"))?,
    );
    dive.mode = Some(match r.u8(0x2c)? {
        0 | 1 => DiveMode::OpenCircuit,
        2 => DiveMode::ClosedCircuit,
        3 => DiveMode::Gauge,
        _ => return Err(invalid("dive mode")),
    });
    dive.device.brand = Some("McLean".into());
    dive.device.model = Some("Extreme".into());
    dive.water_density = Some(density);
    dive.surface_pressure = Some(Pressure::from_bar(surface / 1000.0));
    dive.max_depth = Some(depth(0x43)?);
    dive.avg_depth = Some(depth(0x45)?);
    dive.min_temperature = Some(Temperature::from_celsius(f64::from(r.u8(0x3d)?)));
    dive.max_temperature = Some(Temperature::from_celsius(f64::from(r.u8(0x3e)?)));
    for i in 0usize..8 {
        let offset = 1usize.saturating_add(i.saturating_mul(2));
        let oxygen = r.u8(offset)?;
        let helium = r.u8(offset.saturating_add(1))?;
        if u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
            return Err(invalid("gas composition"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(f64::from(helium)),
            None,
        ));
    }
    let mut previous = None;
    for (i, bytes) in r
        .slice(94, count.saturating_mul(4))?
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
    {
        let s = Reader::new(bytes);
        let flags = s.u8(3)?;
        let gas = usize::from((flags >> 2) & 7);
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(
            u64::try_from(i)
                .map_err(|_| invalid("sample index"))?
                .saturating_add(1)
                .saturating_mul(10),
        );
        sample.depth = Some(Depth::from_metres(f64::from(s.u16_le(0)?) / 10.0));
        sample.temperature = Some(Temperature::from_celsius(f64::from(s.u8(2)?)));
        if flags & 0x80 != 0 {
            sample.setpoint = Some(Pressure::from_bar(
                f64::from(r.u8(0x13usize.saturating_add(usize::from((flags >> 5) & 3)))?) / 100.0,
            ));
        }
        if previous != Some(gas) {
            dive.events.push(Event::new(
                sample.time,
                EventKind::GasSwitch { gas_mix: gas },
            ));
            previous = Some(gas);
        }
        dive.samples.push(sample);
    }
    Ok(dive)
}
