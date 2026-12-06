use super::{Context, Model, invalid, validate_header};
use alloc::{format, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    dive::{Deco, Dive, DiveMode, Event, EventKind, GasMix, Salinity, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};
/// Parses an unchanged CRC-protected header followed by its profile ring bytes.
/// Ambiguous extended sample sizes and Xen CRC coverage are explicit context choices.
///
/// # Errors
/// Rejects header CRCs, dates, modes, gas fractions, event sizes and truncated profiles.
pub fn parse(data: &[u8], context: &Context) -> Result<Dive> {
    let h = context.model.header();
    let reader = Reader::new(data);
    let header = reader.slice(0, h)?;
    validate_header(header, context)?;
    let r = Reader::new(header);
    let mut dive = Dive::default();
    dive.device.brand = Some("Liquivision".into());
    dive.device.model = Some(format!("{:?}", context.model));
    dive.start = Some(
        jiff::civil::DateTime::new(
            i16::try_from(r.u16_le(58)?).map_err(|_| invalid("year"))?,
            i8::try_from(r.u16_le(56)?.saturating_add(1)).map_err(|_| invalid("month"))?,
            i8::try_from(r.u16_le(52)?.saturating_add(1)).map_err(|_| invalid("day"))?,
            i8::try_from(r.u16_le(48)?).map_err(|_| invalid("hour"))?,
            i8::try_from(r.u16_le(46)?).map_err(|_| invalid("minute"))?,
            i8::try_from(r.u16_le(44)?).map_err(|_| invalid("second"))?,
            0,
        )
        .map_err(|_| invalid("invalid local date"))?,
    );
    dive.duration = Some(Duration::from_secs(u64::from(r.u32_le(4)?)));
    dive.number = Some(u32::from(r.u16_le(24)?));
    dive.max_depth = Some(Depth::from_metres(f64::from(r.u16_le(28)?) / 100.0));
    dive.avg_depth = Some(Depth::from_metres(f64::from(r.u16_le(30)?) / 100.0));
    dive.min_temperature = Some(Temperature::from_celsius(
        f64::from(i16::from_le_bytes(r.field(34)?)) / 10.0,
    ));
    dive.max_temperature = Some(Temperature::from_celsius(
        f64::from(i16::from_le_bytes(r.field(36)?)) / 10.0,
    ));
    dive.surface_pressure = Some(Pressure::from_millibar(f64::from(r.u16_le(26)?)));
    match r.u8(38)? {
        0 => {
            dive.salinity = Some(Salinity::Fresh);
            dive.water_density = Some(1000.0);
        }
        1 => {
            dive.water_density = Some(1015.0);
        }
        2 => {
            dive.salinity = Some(Salinity::Salt);
            dive.water_density = Some(1025.0);
        }
        _ => return Err(invalid("water type")),
    }
    dive.mode = Some(if context.model == Model::Xen {
        DiveMode::Gauge
    } else {
        match r.u8(92)? & 15 {
            0 | 2 | 3 => DiveMode::OpenCircuit,
            1 => DiveMode::Gauge,
            _ => return Err(Error::Unsupported("Liquivision dive mode")),
        }
    });
    parse_profile(data, *context, &r, &mut dive)?;
    Ok(dive)
}
fn tank(dive: &mut Dive, transmitters: &mut Vec<u16>, id: u16) -> Result<usize> {
    if let Some(index) = transmitters.iter().position(|t| *t == id) {
        return Ok(index);
    }
    if transmitters.len() >= 11 {
        return Err(invalid("more than eleven transmitters"));
    }
    let mut tank = Tank::default();
    tank.transmitter = Some(format!("{id}"));
    let index = transmitters.len();
    transmitters.push(id);
    dive.tanks.push(tank);
    Ok(index)
}

fn parse_profile(data: &[u8], context: Context, r: &Reader<'_>, dive: &mut Dive) -> Result<()> {
    let h = context.model.header();
    let reader = Reader::new(data);
    let interval = match r.u8(39)? {
        0 => 1u64,
        1 => 2,
        2 => 5,
        3 => 10,
        4 => 30,
        5 => 60,
        _ => return Err(invalid("sample interval index")),
    };
    let samples = r.u32_le(8)?;
    let events = r.u32_le(12)?;
    let minimum = u64::from(samples)
        .saturating_mul(u64::try_from(context.samples.size()).map_err(|_| invalid("sample size"))?)
        .saturating_add(u64::from(events).saturating_mul(6));
    if minimum > u64::try_from(data.len().saturating_sub(h)).map_err(|_| invalid("profile size"))? {
        return Err(invalid("declared profile records exceed available bytes"));
    }
    let mut cursor = h;
    let mut sample_count = 0u32;
    let mut event_count = 0u32;
    let mut setpoint = None;
    let mut stop_depth = None;
    let mut pressures = Vec::new();
    let mut transmitters: Vec<u16> = Vec::new();
    while sample_count < samples || event_count < events {
        let record = reader.u16_le(cursor)?;
        if record & 0x8000 == 0 {
            if sample_count >= samples {
                return Err(invalid("excess sample before declared events"));
            }
            let mut sample = Sample::default();
            sample.time = Duration::from_secs(
                u64::from(sample_count.saturating_add(1)).saturating_mul(interval),
            );
            sample.depth = Some(Depth::from_metres(f64::from(record) / 100.0));
            sample.temperature = Some(Temperature::from_celsius(
                f64::from(i16::from_le_bytes(reader.field(cursor.saturating_add(2))?)) / 10.0,
            ));
            sample.setpoint = setpoint;
            sample.deco = stop_depth.map(|depth| Deco::Stop { depth, time: None });
            sample.pressures = core::mem::take(&mut pressures);
            reader.slice(cursor, context.samples.size())?;
            cursor = cursor.saturating_add(context.samples.size());
            dive.samples.push(sample);
            sample_count = sample_count.saturating_add(1);
            continue;
        }
        if event_count >= events {
            return Err(invalid("excess event before declared samples"));
        }
        let kind = record & 0x7fff;
        reader.slice(cursor, 6)?;
        let body = cursor.saturating_add(6);
        let payload = match kind {
            5 | 7 => 2usize,
            8 => 1,
            15 => {
                if context.key == 0x6748_8403 {
                    4
                } else {
                    6
                }
            }
            16 => 22,
            _ => 0,
        };
        reader.slice(body, payload)?;
        let time =
            Duration::from_secs(u64::from(sample_count.saturating_add(1)).saturating_mul(interval));
        let params = EventContext {
            reader: &reader,
            kind,
            body,
            time,
        };
        parse_event(
            &params,
            dive,
            &mut transmitters,
            &mut pressures,
            &mut setpoint,
            &mut stop_depth,
        )?;
        cursor = body.saturating_add(payload);
        event_count = event_count.saturating_add(1);
    }
    Ok(())
}

struct EventContext<'a, 'b> {
    reader: &'a Reader<'b>,
    kind: u16,
    body: usize,
    time: Duration,
}
fn parse_event(
    params: &EventContext<'_, '_>,
    dive: &mut Dive,
    transmitters: &mut Vec<u16>,
    pressures: &mut Vec<TankPressure>,
    setpoint: &mut Option<Pressure>,
    stop_depth: &mut Option<Depth>,
) -> Result<()> {
    match params.kind {
        1 => dive.events.push(Event::new(
            params.time,
            EventKind::Bookmark { heading: None },
        )),
        7 => {
            let oxygen = params.reader.u8(params.body)?;
            let helium = params.reader.u8(params.body.saturating_add(1))?;
            if u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
                return Err(invalid("gas fractions"));
            }
            let mix = GasMix::new(
                GasFraction::from_percent(f64::from(oxygen)),
                GasFraction::from_percent(f64::from(helium)),
                None,
            );
            let index = if let Some(index) = dive.gas_mixes.iter().position(|g| *g == mix) {
                index
            } else {
                if dive.gas_mixes.len() >= 11 {
                    return Err(invalid("more than eleven gas mixes"));
                }
                dive.gas_mixes.push(mix);
                dive.gas_mixes.len().saturating_sub(1)
            };
            dive.events.push(Event::new(
                params.time,
                EventKind::GasSwitch { gas_mix: index },
            ));
        }
        8 => {
            *setpoint = Some(Pressure::from_bar(
                f64::from(params.reader.u8(params.body)?) / 10.0,
            ));
        }
        15 => {
            let transmitter = params.reader.u16_le(params.body)?;
            let index = tank(dive, transmitters, transmitter)?;
            pressures.push(TankPressure::new(
                index,
                Pressure::from_bar(
                    f64::from(params.reader.u16_le(params.body.saturating_add(2))?) / 100.0,
                ),
            ));
        }
        16 => {
            for i in 0usize..11 {
                let transmitter = params
                    .reader
                    .u16_le(params.body.saturating_add(i.saturating_mul(2)))?;
                tank(dive, transmitters, transmitter)?;
            }
        }
        0 => {}
        _ => {
            let value = if params.kind == 5 {
                let depth = params.reader.u16_le(params.body)?;
                *stop_depth = (depth != 0).then(|| Depth::from_metres(f64::from(depth) / 100.0));
                u32::from(depth)
            } else {
                0
            };
            dive.events.push(Event::new(
                params.time,
                EventKind::Vendor {
                    code: u32::from(params.kind),
                    value,
                },
            ));
        }
    }
    Ok(())
}
