use super::invalid;
use alloc::{string::ToString, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Result,
    bytes::Reader,
    dive::{Deco, Dive, DiveMode, Event, EventKind, GasMix, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};
/// Explicit water density for pressure-to-depth conversion. 1025 kg/m³ is the
/// reference implementation's saltwater assumption, not a recorded device field.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Context {
    density: f64,
}
impl Context {
    /// Selects positive finite water density in kg/m³.
    ///
    /// # Errors
    /// Rejects non-positive, NaN and infinite values.
    pub fn new(density: f64) -> Result<Self> {
        if !density.is_finite() || density <= 0.0 {
            return Err(invalid("water density must be finite and positive"));
        }
        Ok(Self { density })
    }
    fn depth(self, pressure: u16, surface: u16) -> Result<Depth> {
        let relative = pressure
            .checked_sub(surface)
            .ok_or_else(|| invalid("ambient pressure below surface pressure"))?;
        Ok(Depth::from_metres(
            f64::from(relative) * 100.0 / (self.density * 9.80665),
        ))
    }
}
/// Parses an unchanged dive blob after its transport checksum has been stripped.
/// Tank volume and working-pressure encoding remain raw because their units conflict.
///
/// # Errors
/// Rejects truncated tables, invalid dates/gases/IDs and impossible ambient pressures.
pub fn parse(data: &[u8], context: &Context) -> Result<Dive> {
    let reader = Reader::new(data);
    reader.slice(0, 228)?;
    let gases = usize::from(reader.u8(42)?);
    let switches = usize::from(reader.u8(43)?);
    let samples = usize::from(reader.u16_le(80)?);
    let start = 228usize
        .saturating_add(gases.saturating_mul(18))
        .saturating_add(switches.saturating_mul(6));
    reader.slice(start, samples.saturating_mul(16))?;
    let interval = reader.u8(26)?;
    if interval == 0 && samples != 0 {
        return Err(invalid("zero sample interval"));
    }
    let mut dive = Dive::default();
    dive.device.brand = Some("Atomic Aquatics".into());
    let serial = reader.slice(4, 8)?;
    if !serial.is_ascii() {
        return Err(invalid("record serial ASCII"));
    }
    dive.device.serial = Some(
        core::str::from_utf8(serial)
            .map_err(|_| invalid("serial UTF-8"))?
            .into(),
    );
    dive.device.firmware = Some(reader.u16_le(30)?.to_string());
    dive.start = Some(
        jiff::civil::DateTime::new(
            i16::try_from(reader.u16_le(20)?).map_err(|_| invalid("year"))?,
            i8::try_from(reader.u8(22)?).map_err(|_| invalid("month"))?,
            i8::try_from(reader.u8(23)?).map_err(|_| invalid("day"))?,
            i8::try_from(reader.u8(24)?).map_err(|_| invalid("hour"))?,
            i8::try_from(reader.u8(25)?).map_err(|_| invalid("minute"))?,
            0,
            0,
        )
        .map_err(|_| invalid("invalid local date"))?,
    );
    dive.mode = Some(match reader.u8(36)? {
        0 | 2 => DiveMode::OpenCircuit,
        1 => DiveMode::ClosedCircuit,
        _ => return Err(invalid("dive mode")),
    });
    dive.number = Some(u32::from(reader.u16_le(34)?));
    dive.duration = Some(Duration::from_secs(
        u64::from(reader.u16_le(88)?).saturating_mul(60),
    ));
    let surface = reader.u16_le(38)?;
    dive.surface_pressure = Some(Pressure::from_millibar(f64::from(surface)));
    dive.max_depth = Some(context.depth(reader.u16_le(86)?, surface)?);
    let (ids, transmitter) = parse_gases(data, gases, &mut dive)?;
    let params = SampleContext {
        offset: start,
        count: samples,
        interval,
        surface,
        context,
        ids: &ids,
        transmitter,
    };
    samples_from_bytes(data, &params, &mut dive)?;
    Ok(dive)
}
fn parse_gases(data: &[u8], count: usize, dive: &mut Dive) -> Result<(Vec<u8>, Option<usize>)> {
    let reader = Reader::new(data);
    let mut ids = Vec::new();
    let mut transmitter = None;
    for i in 0..count {
        let offset = 228usize.saturating_add(i.saturating_mul(18));
        let id = reader.u8(offset)?;
        if ids.contains(&id) {
            return Err(invalid("duplicate gas mix identifier"));
        }
        ids.push(id);
        let oxygen = reader.u8(offset.saturating_add(4))?;
        let helium = reader.u8(offset.saturating_add(5))?;
        if u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
            return Err(invalid("gas fractions exceed 100 percent"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(f64::from(helium)),
            None,
        ));
        let mut tank = Tank::default();
        tank.gas_mix = Some(i);
        tank.begin_pressure = Some(Pressure::from_psi(f64::from(
            reader.u16_le(offset.saturating_add(6))?,
        )));
        tank.end_pressure = Some(Pressure::from_psi(f64::from(
            reader.u16_le(offset.saturating_add(14))?,
        )));
        dive.tanks.push(tank);
        if reader.u16_le(offset.saturating_add(12))? == 1 {
            if transmitter.is_some() {
                return Err(invalid("multiple pressure-transmitter tanks"));
            }
            transmitter = Some(i);
        }
    }
    Ok((ids, transmitter))
}
struct SampleContext<'a> {
    offset: usize,
    count: usize,
    interval: u8,
    surface: u16,
    context: &'a Context,
    ids: &'a [u8],
    transmitter: Option<usize>,
}
fn samples_from_bytes(data: &[u8], params: &SampleContext<'_>, dive: &mut Dive) -> Result<()> {
    let reader = Reader::new(data);
    let mut active = None;
    let mut deco = None;
    for i in 0..params.count {
        let offset = params.offset.saturating_add(i.saturating_mul(16));
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(
            u64::try_from(i.saturating_add(1))
                .map_err(|_| invalid("sample index"))?
                .saturating_mul(u64::from(params.interval)),
        );
        sample.depth = Some(
            params
                .context
                .depth(reader.u16_le(offset)?, params.surface)?,
        );
        sample.temperature = Some(Temperature::from_fahrenheit(f64::from(
            reader.u8(offset.saturating_add(8))?,
        )));
        let id = reader.u8(offset.saturating_add(4))?;
        let gas = params
            .ids
            .iter()
            .position(|known| *known == id)
            .ok_or_else(|| invalid("sample mix ID absent from gas table"))?;
        if active != Some(gas) {
            dive.events.push(Event::new(
                sample.time,
                EventKind::GasSwitch { gas_mix: gas },
            ));
            active = Some(gas);
        }
        if let Some(tank) = params.transmitter {
            sample.pressures.push(TankPressure::new(
                tank,
                Pressure::from_psi(f64::from(reader.u16_le(offset.saturating_add(2))?)),
            ));
        }
        let ndl = reader.u8(offset.saturating_add(5))?;
        let warning = reader.u8(offset.saturating_add(11))?;
        if ndl != 0 {
            deco = Some(Deco::Ndl {
                time: Duration::from_secs(u64::from(ndl).saturating_mul(60)),
            });
        } else if warning & 2 != 0 {
            deco = None;
        }
        sample.deco = deco;
        if warning != 0 {
            dive.events.push(Event::new(
                sample.time,
                EventKind::Vendor {
                    code: u32::from(warning),
                    value: 0,
                },
            ));
        }
        dive.samples.push(sample);
    }
    Ok(())
}
