use super::invalid;
use alloc::{format, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    dive::{
        Deco, DecoModel, Dive, DiveMode, Event, EventKind, GasMix, GasUsage, Location, Sample,
        Tank, TankPressure,
    },
    units::{Depth, GasFraction, Pressure, Temperature},
};
/// Parses Symbios type-length records, including the pre-1.12 short GF record variant.
/// Unknown record types are skipped by their declared length. Old timestamps retain their
/// device civil value with no inferred host timezone. Disabled nonempty gas slots are kept.
/// Footer duration is end minus start, without disputed surface-time subtraction.
/// # Errors
/// Invalid record lengths, duplicate/missing headers, unknown model/mode, gas/GF/date errors,
/// reversed footer time or arithmetic overflow.
pub fn parse(data: &[u8]) -> Result<Dive> {
    let records = records(data)?;
    let header = records
        .first()
        .filter(|(kind, _)| *kind == 1)
        .map(|(_, bytes)| *bytes)
        .ok_or_else(|| invalid("missing first header record"))?;
    if records.iter().filter(|(kind, _)| *kind == 1).count() != 1 {
        return Err(invalid("duplicate header"));
    }
    let version = records
        .iter()
        .find(|(kind, _)| *kind == 15)
        .map(|(_, record)| Reader::new(record).field::<2>(2))
        .transpose()?
        .unwrap_or([0, 0]);
    validate_lengths(&records, version)?;
    let (dive, start, interval) = header_fields(header, version)?;
    let mut state = State {
        dive,
        interval,
        elapsed: interval,
        sample: None,
        depth_seen: false,
        gases: Vec::new(),
        slots: Vec::new(),
        tanks: Vec::new(),
    };
    for (_, record) in records.iter().filter(|(kind, _)| *kind == 17) {
        let r = Reader::new(record);
        let oxygen = r.u8(3)?;
        let helium = r.u8(4)?;
        if oxygen == 0 && helium == 0 {
            continue;
        }
        let id = r.u8(2)?;
        if state.slots.iter().any(|(slot, _)| *slot == id) {
            return Err(invalid("duplicate gas slot"));
        }
        let usage = if id < 5 {
            GasUsage::OpenCircuit
        } else {
            GasUsage::Diluent
        };
        let index = state.gas(oxygen, helium, Some(usage))?;
        state.slots.push((id, index));
    }
    let mut end = None;
    for (kind, record) in records {
        let r = Reader::new(record);
        match kind {
            1 | 15 => continue,
            12 => {
                end = Some(r.u32_le(8)?);
                continue;
            }
            _ => {}
        }
        if state.sample.is_none() {
            let mut sample = Sample::default();
            sample.time = Duration::from_secs(state.elapsed);
            state.sample = Some(sample);
        }
        state.apply(kind, r)?;
    }
    if let Some(sample) = state.sample.take() {
        state.dive.samples.push(sample);
    }
    state.dive.duration = Some(Duration::from_secs(if let Some(end) = end {
        u64::from(
            end.checked_sub(start)
                .ok_or_else(|| invalid("footer before start"))?,
        )
    } else {
        state
            .dive
            .samples
            .last()
            .map_or(0, |sample| sample.time.as_secs())
    }));
    Ok(state.dive)
}
fn records(data: &[u8]) -> Result<Vec<(u8, &[u8])>> {
    let mut cursor = 0usize;
    let mut records = Vec::new();
    while cursor < data.len() {
        let r = Reader::new(data);
        let kind = r.u8(cursor)?;
        let length = usize::from(r.u8(cursor.saturating_add(1))?);
        if length < 2 {
            return Err(invalid("record length below two"));
        }
        records.push((kind, r.slice(cursor, length)?));
        cursor = cursor
            .checked_add(length)
            .ok_or_else(|| invalid("record offset overflow"))?;
    }
    Ok(records)
}
fn validate_lengths(records: &[(u8, &[u8])], version: [u8; 2]) -> Result<()> {
    for (kind, record) in records {
        let expected = match kind {
            1 => Some(64),
            2 | 3 | 4 | 5 | 11 | 14 | 15 | 16 | 20 => Some(4),
            6 | 8 | 13 => Some(12),
            7 => Some(68),
            10 | 12 => Some(16),
            19 => Some(6),
            21 if record.len() == 6 && version < [1, 12] => Some(6),
            9 | 17 | 18 | 21 => Some(8),
            _ => None,
        };
        if expected.is_some_and(|length| record.len() != length) {
            return Err(invalid("known record length"));
        }
    }
    Ok(())
}
struct State {
    dive: Dive,
    interval: u64,
    elapsed: u64,
    sample: Option<Sample>,
    depth_seen: bool,
    gases: Vec<(u8, u8)>,
    slots: Vec<(u8, usize)>,
    tanks: Vec<(u8, u16)>,
}
impl State {
    fn gas(&mut self, oxygen: u8, helium: u8, usage: Option<GasUsage>) -> Result<usize> {
        if u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
            return Err(invalid("gas composition"));
        }
        if let Some(index) = self.gases.iter().position(|&gas| gas == (oxygen, helium)) {
            return Ok(index);
        }
        self.gases.push((oxygen, helium));
        self.dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(f64::from(helium)),
            usage,
        ));
        Ok(self.gases.len().saturating_sub(1))
    }
    fn event(&mut self, kind: EventKind) {
        self.dive
            .events
            .push(Event::new(Duration::from_secs(self.elapsed), kind));
    }
    fn pressure(
        &mut self,
        namespace: u8,
        id: u16,
        value: Pressure,
        gas: Option<usize>,
    ) -> Result<()> {
        let index = if let Some(index) = self.tanks.iter().position(|&key| key == (namespace, id)) {
            index
        } else {
            self.tanks.push((namespace, id));
            let mut tank = Tank::default();
            tank.transmitter = Some(format!("{namespace}:{id}"));
            tank.gas_mix = gas;
            tank.begin_pressure = Some(value);
            if namespace == 1 {
                tank.usage = Some(GasUsage::Oxygen);
            }
            self.dive.tanks.push(tank);
            self.tanks.len().saturating_sub(1)
        };
        if let Some(tank) = self.dive.tanks.get_mut(index) {
            tank.end_pressure = Some(value);
        }
        self.sample
            .as_mut()
            .ok_or_else(|| invalid("pressure before sample"))?
            .pressures
            .push(TankPressure::new(index, value));
        Ok(())
    }
    fn depth(&mut self, r: Reader<'_>) -> Result<()> {
        if self.depth_seen {
            if let Some(sample) = self.sample.take() {
                self.dive.samples.push(sample);
            }
            self.elapsed = self
                .elapsed
                .checked_add(self.interval)
                .ok_or_else(|| invalid("sample time overflow"))?;
            let mut sample = Sample::default();
            sample.time = Duration::from_secs(self.elapsed);
            self.sample = Some(sample);
        }
        self.depth_seen = true;
        let depth = Depth::from_metres(f64::from(r.u16_le(2)?) / 100.0);
        if self
            .dive
            .max_depth
            .is_none_or(|previous| previous.metres() < depth.metres())
        {
            self.dive.max_depth = Some(depth);
        }
        self.sample
            .as_mut()
            .ok_or_else(|| invalid("depth sample state"))?
            .depth = Some(depth);
        Ok(())
    }
    fn ppo2(&mut self, kind: u8, r: Reader<'_>) -> Result<()> {
        let values = r
            .slice(2, 3)?
            .iter()
            .map(|&value| Some(Pressure::from_bar(f64::from(value) / 100.0)))
            .collect();
        self.sample
            .as_mut()
            .ok_or_else(|| invalid("ppO2 sample state"))?
            .ppo2_sensors = values;
        if kind == 13 {
            self.pressure(
                1,
                r.u16_le(10)?,
                Pressure::from_bar(f64::from(r.u16_le(8)?) / 10.0),
                None,
            )?;
        }
        Ok(())
    }
    fn apply(&mut self, kind: u8, r: Reader<'_>) -> Result<()> {
        match kind {
            2 => {
                let gas = self.gas(r.u8(2)?, r.u8(3)?, None)?;
                self.event(EventKind::GasSwitch { gas_mix: gas });
            }
            3 => self.depth(r)?,
            4 => {
                self.sample
                    .as_mut()
                    .ok_or_else(|| invalid("temperature sample state"))?
                    .temperature = Some(Temperature::from_celsius(f64::from(r.u16_le(2)?) / 10.0));
            }
            5 => self.event(EventKind::Vendor {
                code: 5,
                value: u32::from(r.u8(2)?),
            }),
            6 => {
                let id = r.u8(2)?;
                let gas = self
                    .slots
                    .iter()
                    .find_map(|&(slot, index)| (slot == id).then_some(index));
                if let Some(gas) = gas {
                    self.event(EventKind::GasSwitch { gas_mix: gas });
                }
                self.pressure(
                    0,
                    r.u16_le(8)?,
                    Pressure::from_bar(f64::from(r.u16_le(6)?) / 10.0),
                    gas,
                )?;
            }
            8 => {
                let longitude = f64::from(i32::from_le_bytes(r.field(4)?)) / 1_000_000.0;
                let latitude = f64::from(i32::from_le_bytes(r.field(8)?)) / 1_000_000.0;
                if !(-180.0..=180.0).contains(&longitude) || !(-90.0..=90.0).contains(&latitude) {
                    return Err(invalid("GPS coordinates"));
                }
                self.dive.location = Some(Location::new(latitude, longitude));
            }
            9 | 13 => self.ppo2(kind, r)?,
            10 => {
                let ceiling = r.u8(3)?;
                let sample = self
                    .sample
                    .as_mut()
                    .ok_or_else(|| invalid("deco sample state"))?;
                sample.cns = Some(f64::from(r.u8(4)?));
                sample.ceiling = Some(Depth::from_metres(f64::from(ceiling)));
                sample.time_to_surface = Some(Duration::from_secs(u64::from(r.u16_le(8)?)));
                if ceiling == 0 {
                    sample.deco = Some(Deco::Ndl {
                        time: Duration::from_secs(u64::from(r.u8(2)?).saturating_mul(60)),
                    });
                } else {
                    sample.deco = None;
                    self.event(EventKind::Vendor {
                        code: 10,
                        value: u32::from(ceiling),
                    });
                }
            }
            11 if self.dive.deco_model.is_none() => {
                let low = r.u8(2)?;
                let high = r.u8(3)?;
                if low > high || high > 100 {
                    return Err(invalid("gradient factors"));
                }
                self.dive.deco_model = Some(DecoModel::Buhlmann {
                    gf_low: low,
                    gf_high: high,
                });
            }
            14 => self.event(EventKind::Bookmark {
                heading: Some(u32::from(r.u16_le(2)?)),
            }),
            16 => self.event(EventKind::Vendor {
                code: 16,
                value: u32::from(r.u8(2)?),
            }),
            18 => self.pressure(
                2,
                u16::from(r.u8(2)?),
                Pressure::from_bar(f64::from(r.u16_le(6)?) / 100.0),
                None,
            )?,
            21 if r.slice(0, 8).is_ok() => {
                self.sample
                    .as_mut()
                    .ok_or_else(|| invalid("GF sample state"))?
                    .gradient_factor = Some(r.u8(6)?);
            }
            _ => {}
        }
        Ok(())
    }
}

fn header_fields(header: &[u8], version: [u8; 2]) -> Result<(Dive, u32, u64)> {
    let r = Reader::new(header);
    let model = r.u8(2)?;
    if !matches!(model, 1 | 7) {
        return Err(Error::Unsupported("Symbios dive model"));
    }
    let interval = u64::from(r.u8(10)?);
    if interval == 0 {
        return Err(invalid("zero sample interval"));
    }
    let mut dive = Dive::default();
    dive.device.brand = Some("Halcyon".into());
    dive.device.model = Some(
        if model == 1 {
            "Symbios HUD"
        } else {
            "Symbios Handset"
        }
        .into(),
    );
    dive.device.serial = Some(format!("{}", r.u32_le(28)?));
    dive.device.firmware = Some(format!("{}.{}.{}", r.u8(5)?, r.u8(6)?, r.u8(7)?));
    dive.number = Some(u32::from(r.u16_le(18)?));
    dive.mode = Some(match r.u8(13)? {
        0 | 3 => DiveMode::OpenCircuit,
        1 | 2 => DiveMode::ClosedCircuit,
        4 => DiveMode::Gauge,
        _ => return Err(invalid("dive mode")),
    });
    dive.surface_pressure = Some(Pressure::from_millibar(f64::from(r.u16_le(16)?)));
    let start = r.u32_le(24)?;
    let timestamp = jiff::Timestamp::from_second(1_609_459_200i64.saturating_add(i64::from(start)))
        .map_err(|_| invalid("start timestamp"))?;
    let offset = if version >= [1, 9] {
        Some(i32::from(i8::from_ne_bytes([r.u8(14)?])).saturating_mul(3600))
    } else {
        None
    };
    let zone =
        jiff::tz::Offset::from_seconds(offset.unwrap_or(0)).map_err(|_| invalid("UTC offset"))?;
    dive.start = Some(zone.to_datetime(timestamp));
    dive.utc_offset = offset;
    Ok((dive, start, interval))
}
