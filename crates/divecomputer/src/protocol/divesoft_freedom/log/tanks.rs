//! DLF gas configuration and transmitter-slot mapping from the family specification.
use super::{gas, records};
use crate::error::invalid;
use crate::{
    Result,
    bytes::Reader,
    dive::{Dive, GasUsage, Sample, Tank, TankPressure},
    units::{Pressure, Volume},
};
use core::time::Duration;

pub(super) struct Tanks {
    slots: [Option<usize>; 12],
}

/// Configuration precedes header/event gases in the stable output gas list.
pub(super) fn prepare(dive: &mut Dive, data: &[u8], width: usize) -> Result<Tanks> {
    let mut tanks = Tanks { slots: [None; 12] };
    let mut previous = None;
    records(data, width, |r, class, id, _| {
        if class != 6 || id != 7 {
            return Ok(());
        }
        let raw_id = r.u8(11)?;
        let gas_id = if raw_id <= 9 && previous.is_some_and(|last| raw_id <= last) {
            raw_id
                .checked_add(10)
                .ok_or_else(|| invalid("gas ID repair"))?
        } else {
            raw_id
        };
        previous = Some(gas_id);
        let usage = match gas_id {
            10 => GasUsage::Oxygen,
            11 => GasUsage::Diluent,
            _ => GasUsage::OpenCircuit,
        };
        let gas_mix = gas(dive, r.u8(4)?, r.u8(5)?, usage)?;
        let slot = tanks
            .slots
            .get_mut(usize::from(r.u8(10)?))
            .ok_or_else(|| invalid("transmitter slot"))?;
        let volume = r.u16_le(6)?;
        let volume =
            (volume > 0 && volume <= 990).then(|| Volume::from_litres(f64::from(volume) / 10.0));
        let working = r.u16_le(8)?;
        let working =
            (working > 0 && working <= 400).then(|| Pressure::from_bar(f64::from(working)));
        if let Some(index) = *slot {
            let existing = dive.tanks.get(index).ok_or_else(|| invalid("tank index"))?;
            if existing.gas_mix != Some(gas_mix)
                || existing.volume != volume
                || existing.working_pressure != working
            {
                return Err(invalid("conflicting transmitter configuration"));
            }
        } else {
            *slot = Some(dive.tanks.len());
            let mut tank = Tank::default();
            tank.gas_mix = Some(gas_mix);
            tank.usage = Some(usage);
            tank.volume = volume;
            tank.working_pressure = working;
            dive.tanks.push(tank);
        }
        Ok(())
    })?;
    records(data, width, |r, class, id, _| {
        if class == 6 && id == 9 {
            for entry in r.slice(4, 12)?.as_chunks::<3>().0 {
                let entry = Reader::new(entry);
                if entry.u8(2)? & 1 != 0 {
                    gas(dive, entry.u8(0)?, entry.u8(1)?, GasUsage::Diluent)?;
                }
            }
        }
        Ok(())
    })?;
    Ok(tanks)
}
impl Tanks {
    pub(super) fn pressures(&self, dive: &mut Dive, r: Reader<'_>, time: Duration) -> Result<()> {
        let mut sample = Sample::default();
        sample.time = time;
        for (slot, raw) in self.slots.iter().zip(r.slice(4, 12)?) {
            if matches!(raw, 0 | 255) {
                continue;
            }
            // Without a configuration record the tank identity is unknown.
            let Some(index) = *slot else {
                continue;
            };
            let pressure = Pressure::from_bar(f64::from(*raw) * 2.0);
            let tank = dive
                .tanks
                .get_mut(index)
                .ok_or_else(|| invalid("tank index"))?;
            tank.begin_pressure.get_or_insert(pressure);
            tank.end_pressure = Some(pressure);
            sample.pressures.push(TankPressure::new(index, pressure));
        }
        if !sample.pressures.is_empty() {
            dive.samples.push(sample);
        }
        Ok(())
    }
}
