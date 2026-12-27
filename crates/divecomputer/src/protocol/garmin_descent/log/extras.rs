//! FIT transmitter mapping, local clock correlations and CCR setpoint alerts.
use super::{Field, fit, number};
use crate::error::invalid;
use crate::{
    Result,
    dive::{Dive, DiveMode, Sample, Tank, TankPressure},
    units::Pressure,
};
use alloc::{collections::BTreeMap, string::ToString};
use core::time::Duration;

struct Sensor {
    tank: usize,
    summary_end: bool,
}
pub(super) struct Context {
    sensors: BTreeMap<u32, Sensor>,
    low: Option<Pressure>,
    high: Option<Pressure>,
    active: Option<Pressure>,
}
impl Context {
    pub(super) fn prepare(data: &[u8], dive: &mut Dive) -> Result<Self> {
        let mut context = Self {
            sensors: BTreeMap::new(),
            low: None,
            high: None,
            active: None,
        };
        let mut zone = None;
        fit::visit(data, |kind, fields, time| {
            match kind {
                147 if number(fields, 52) == Some(28) => {
                    let sensor = sensor(fields)?;
                    let index = context.ensure(dive, sensor);
                    if let Some(name) = fit::text(fields, 2)? {
                        dive.tanks
                            .get_mut(index)
                            .ok_or_else(|| invalid("tank index"))?
                            .name = Some(name.to_string());
                    }
                }
                258 => {
                    context.low = pressure(fields, 23)?.or(context.low);
                    context.high = pressure(fields, 26)?.or(context.high);
                }
                2 => {
                    if let Some(offset) = device_zone(fields)? {
                        set_zone(&mut zone, 1, offset)?;
                    }
                }
                34 | 162 => {
                    if let (Some(local), Some(utc)) =
                        (number(fields, if kind == 34 { 5 } else { 3 }), time)
                    {
                        let offset = i64::try_from(local)
                            .map_err(|_| invalid("local timestamp"))?
                            .checked_sub(i64::from(utc))
                            .ok_or_else(|| invalid("local timestamp offset"))?;
                        let rank = if kind == 34 { 3 } else { 2 };
                        set_zone(&mut zone, rank, offset)?;
                    }
                }
                _ => {}
            }
            Ok(())
        })?;
        // Configured pod order wins even when summaries occur earlier in the file.
        fit::visit(data, |kind, fields, _| {
            if kind == 323 {
                let sensor = sensor(fields)?;
                let index = context.ensure(dive, sensor);
                let tank = dive
                    .tanks
                    .get_mut(index)
                    .ok_or_else(|| invalid("tank index"))?;
                tank.begin_pressure = pressure(fields, 1)?.or(tank.begin_pressure);
                if let Some(end) = pressure(fields, 2)? {
                    tank.end_pressure = Some(end);
                    context
                        .sensors
                        .get_mut(&sensor)
                        .ok_or_else(|| invalid("sensor index"))?
                        .summary_end = true;
                }
            }
            Ok(())
        })?;
        if let Some((_, offset)) = zone {
            let start = dive.start.ok_or_else(|| invalid("missing start time"))?;
            dive.start = Some(
                start
                    .checked_add(jiff::Span::new().seconds(i64::from(offset)))
                    .map_err(|_| invalid("local start time"))?,
            );
            dive.utc_offset = Some(offset);
        }
        context.active = context.low;
        Ok(context)
    }
    fn ensure(&mut self, dive: &mut Dive, sensor: u32) -> usize {
        self.sensors
            .entry(sensor)
            .or_insert_with(|| {
                let tank = dive.tanks.len();
                let mut item = Tank::default();
                item.transmitter = Some(sensor.to_string());
                dive.tanks.push(item);
                Sensor {
                    tank,
                    summary_end: false,
                }
            })
            .tank
    }
    pub(super) fn initial_setpoint(&self, mode: Option<DiveMode>) -> Option<Pressure> {
        if mode == Some(DiveMode::ClosedCircuit) {
            self.low
        } else {
            None
        }
    }
    pub(super) fn setpoint(
        &mut self,
        dive: &mut Dive,
        previous: &mut Sample,
        alert: u64,
        time: Duration,
    ) {
        let setpoint = match alert {
            24 | 26 => {
                self.active = self.low;
                self.low
            }
            25 | 27 => {
                self.active = self.high;
                self.high
            }
            29 => None,
            30 => self.active,
            _ => return,
        };
        previous.setpoint = setpoint;
        if let Some(value) = setpoint {
            let mut sample = Sample::default();
            sample.time = time;
            sample.setpoint = Some(value);
            dive.samples.push(sample);
        }
    }
    pub(super) fn pressure(
        &mut self,
        dive: &mut Dive,
        fields: &[Field<'_>],
        time: Duration,
    ) -> Result<()> {
        let Some(pressure) = pressure(fields, 1)? else {
            return Ok(());
        };
        let sensor = sensor(fields)?;
        let index = self.ensure(dive, sensor);
        let tank = dive
            .tanks
            .get_mut(index)
            .ok_or_else(|| invalid("tank index"))?;
        tank.begin_pressure.get_or_insert(pressure);
        if !self
            .sensors
            .get(&sensor)
            .ok_or_else(|| invalid("sensor index"))?
            .summary_end
        {
            tank.end_pressure = Some(pressure);
        }
        let mut sample = Sample::default();
        sample.time = time;
        sample.pressures.push(TankPressure::new(index, pressure));
        dive.samples.push(sample);
        Ok(())
    }
}
fn sensor(fields: &[Field<'_>]) -> Result<u32> {
    u32::try_from(number(fields, 0).ok_or_else(|| invalid("missing tank sensor ID"))?)
        .map_err(|_| invalid("tank sensor ID"))
}
fn pressure(fields: &[Field<'_>], field: u8) -> Result<Option<Pressure>> {
    number(fields, field)
        .map(|value| super::as_f64(value).map(|value| Pressure::from_bar(value / 100.0)))
        .transpose()
}
fn device_zone(fields: &[Field<'_>]) -> Result<Option<i64>> {
    let Some(active) = number(fields, 0) else {
        return Ok(None);
    };
    let active = usize::try_from(active).map_err(|_| invalid("active time zone"))?;
    let Some(utc) = number(fields, 1) else {
        return Ok(None);
    };
    let utc = u32::try_from(utc).map_err(|_| invalid("system-to-UTC offset"))?;
    let Some(local) = fit::u32_at(fields, 2, active)? else {
        return Ok(None);
    };
    // Both offsets share the device's system-time origin. Retain the signed
    // modular difference when a negative offset is encoded as uint32.
    let seconds = i32::from_ne_bytes(local.wrapping_sub(utc).to_ne_bytes());
    Ok(Some(i64::from(seconds)))
}
fn set_zone(zone: &mut Option<(u8, i32)>, rank: u8, seconds: i64) -> Result<()> {
    let offset = i32::try_from(seconds).map_err(|_| invalid("UTC offset"))?;
    jiff::tz::Offset::from_seconds(offset).map_err(|_| invalid("UTC offset"))?;
    if zone.is_none_or(|(current, _)| rank >= current) {
        *zone = Some((rank, offset));
    }
    Ok(())
}
