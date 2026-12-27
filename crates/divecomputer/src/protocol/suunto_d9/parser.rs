//! Model-dependent headers, sampled channels and bounded event blocks.
use super::Model;
use crate::bytes::Reader;
use crate::civil::datetime;
use crate::error::invalid;
use crate::protocol::suunto_solution_eon::parser::gas;
use crate::{
    Error, Result,
    dive::{Dive, DiveMode, Event, EventKind, GasMix, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};
use alloc::{string::String, vec::Vec};
use core::time::Duration;
/// Explicit choices for fields whose layout is uncertain in the specification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParseOptions {
    /// Permit the documented but unconfirmed 12-byte `HelO2` block when the normal
    /// profile prefix is absent. The skipped bytes remain in the original raw dive.
    pub helo2_extra_block: bool,
    /// Length after event 06's code: four or five bytes. Required when event 06 occurs
    /// on DX, Vyper Novo or D6i format 18724062; other models require four.
    pub extended_gas_event: Option<bool>,
}
/// Parses a model-specific record. Ambiguous extended events and `HelO2` padding need
/// explicit [`ParseOptions`] through [`parse_with_options`]. Unknown bytes stay raw.
/// # Errors
/// Returns malformed date/gas/channel/profile/event errors or unsupported layout.
pub fn parse(model: Model, data: &[u8]) -> Result<Dive> {
    parse_with_options(model, data, ParseOptions::default())
}
/// Parses the complete chronological dive data (record pointers excluded).
/// Events 02 and 04 retain raw parameters as vendor events because their meaning is
/// uncertain. No synthetic surface samples or timezone are invented.
/// # Errors
/// Rejects truncated/unknown events, invalid marker links, unknown channels, bad gas
/// indices/compositions, unsupported layout IDs and unapproved uncertain extensions.
pub fn parse_with_options(model: Model, data: &[u8], options: ParseOptions) -> Result<Dive> {
    if data.len() > model.end() - 0x19a - 4 {
        return Err(invalid("record exceeds profile ring"));
    }
    let id = Reader::new(data).u32_le(1)?;
    let (mut dive, interval, mode) = parse_header(model, data)?;
    let table = gas_table(model, id)?;
    let composition = parse_gases(data, model.group(), mode, &table, &mut dive)?;
    let config = match model.group() {
        0 => 0x3a,
        1 => 0x3b,
        _ => table.table + table.entries * 6,
    };
    let (channels, cursor) = channels(data, config)?;
    let mut profile = Profile {
        data,
        model,
        id,
        options,
        composition: &composition,
        interval,
        cursor,
        tick: 0,
        marker: 0,
    };
    profile.decode(&channels, &mut dive)?;
    Ok(dive)
}
fn parse_header(model: Model, data: &[u8]) -> Result<(Dive, u64, u8)> {
    let reader = Reader::new(data);
    let group = model.group();
    let (date_at, time_at, interval_at, mode_at) = match group {
        0 | 1 => (0x11, 0x0b, 0x18, 0x19),
        2 => (0x17, 0x0d, 0x1e, 0x1f),
        3 => (0x13, 0x0d, 0x1e, 0x1d),
        _ => (0x17, 0x0d, 0x22, 0x21),
    };
    let mut dive = Dive::default();
    dive.device.brand = Some(String::from("Suunto"));
    let (year, month, day, hour, minute, second) = if group >= 3 {
        (
            reader.u16_le(date_at)?,
            reader.u8(date_at + 2)?,
            reader.u8(date_at + 3)?,
            reader.u8(date_at + 4)?,
            reader.u8(date_at + 5)?,
            reader.u8(date_at + 6)?,
        )
    } else {
        (
            reader.u16_le(date_at + 3)?,
            reader.u8(date_at + 5)?,
            reader.u8(date_at + 6)?,
            reader.u8(date_at)?,
            reader.u8(date_at + 1)?,
            reader.u8(date_at + 2)?,
        )
    };
    dive.start = Some(datetime(year, month, day, hour, minute, second)?);
    let seconds =
        u64::from(reader.u16_le(time_at)?) * if group == 0 || group == 2 { 60 } else { 1 };
    dive.duration = Some(Duration::from_secs(seconds));
    dive.max_depth = Some(Depth::from_metres(f64::from(reader.u16_le(9)?) / 100.0));
    let interval = u64::from(reader.u8(interval_at)?);
    if interval == 0 {
        return Err(invalid("zero sample interval"));
    }
    let mode = reader.u8(mode_at)?;
    dive.mode = Some(match mode {
        0 | 1 | 4 => DiveMode::OpenCircuit,
        2 => DiveMode::Gauge,
        3 => DiveMode::Freedive,
        5 if group == 4 => DiveMode::ClosedCircuit,
        _ => return Err(invalid("unknown gas mode")),
    });
    Ok((dive, interval, mode))
}
struct GasTable {
    table: usize,
    entries: usize,
    initial_at: usize,
}
fn gas_table(model: Model, id: u32) -> Result<GasTable> {
    let group = model.group();
    let (table, entries, initial_at) = match group {
        0 | 1 => (0x21, 3, 0),
        2 => (0x54, 8, 0x26),
        3 => {
            let (table, initial) = if model.code() == 0x1b {
                (0x87, 0x28)
            } else {
                match id {
                    0x1871_c062 | 0x1871_c063 => (0x5f, 0x28),
                    0x1872_4062 => (0x67, 0x2d),
                    _ => return Err(Error::Unsupported("Suunto i-series logbook ID")),
                }
            };
            let count = match model.code() {
                0x19 | 0x1e | 0x1f | 0x20 => 1,
                0x1b => 8,
                _ => {
                    if matches!(id, 0x1871_c063 | 0x1872_4062) {
                        3
                    } else {
                        2
                    }
                }
            };
            (table, count, initial)
        }
        _ => (
            match id {
                0x1892_2062 => 0xc1,
                0x1892_4062 => 0xc3,
                _ => return Err(Error::Unsupported("Suunto DX logbook ID")),
            },
            11,
            0x31,
        ),
    };
    Ok(GasTable {
        table,
        entries,
        initial_at,
    })
}
fn parse_gases(
    data: &[u8],
    group: u8,
    mode: u8,
    layout: &GasTable,
    dive: &mut Dive,
) -> Result<Vec<(u8, u8)>> {
    let reader = Reader::new(data);
    let GasTable {
        table,
        entries,
        initial_at,
    } = *layout;
    let mut composition = Vec::new();
    if mode == 0 {
        dive.gas_mixes.push(gas(21)?);
        composition.push((21, 0));
    } else if !matches!(mode, 2 | 3) {
        for k in 0..entries {
            let (o, h) = if group <= 1 {
                let o = reader.u8(table + k)?;
                if matches!(o, 0 | 255) {
                    break;
                }
                (o, 0)
            } else {
                (reader.u8(table + k * 6 + 1)?, reader.u8(table + k * 6 + 2)?)
            };
            if u16::from(o) + u16::from(h) > 100 {
                return Err(invalid("gas composition exceeds 100 percent"));
            }
            dive.gas_mixes.push(GasMix::new(
                GasFraction::from_percent(f64::from(o)),
                GasFraction::from_percent(f64::from(h)),
                None,
            ));
            composition.push((o, h));
        }
        if dive.gas_mixes.is_empty() {
            return Err(invalid("empty gas table"));
        }
    }
    if !dive.gas_mixes.is_empty() {
        let raw = if group <= 1 || mode == 0 {
            0
        } else {
            reader.u8(initial_at)?
        };
        let initial = if group == 4 && mode != 0 {
            usize::from(raw & 0x7f) + if raw & 0x80 == 0 { 3 } else { 0 }
        } else {
            usize::from(raw)
        };
        if initial >= dive.gas_mixes.len() {
            return Err(invalid("initial gas index"));
        }
        dive.events.push(Event::new(
            Duration::ZERO,
            EventKind::GasSwitch { gas_mix: initial },
        ));
    }
    Ok(composition)
}
type Channel = (u8, u8, f64);
fn channels(data: &[u8], config: usize) -> Result<(Vec<Channel>, usize)> {
    let reader = Reader::new(data);
    let n = usize::from(reader.u8(config)?);
    if !(1..=3).contains(&n) {
        return Err(invalid("sample channel count"));
    }
    let mut channels = Vec::new();
    for k in 0..n {
        let p = config + 2 + k * 3;
        let kind = reader.u8(p)?;
        if !matches!(kind, 0x64 | 0x68 | 0x74) {
            return Err(invalid("unknown channel type"));
        }
        let period = reader.u8(p + 1)?;
        let divisor = match (reader.u8(p + 2)? >> 2) & 7 {
            0 => 1.0,
            1 => 2.0,
            2 => 4.0,
            3 => 5.0,
            4 => 10.0,
            5 => 50.0,
            6 => 100.0,
            _ => 1000.0,
        };
        channels.push((kind, period, divisor));
    }
    if channels.iter().all(|(_, period, _)| *period == 0) {
        return Err(invalid("all channels disabled"));
    }
    Ok((channels, config + 2 + n * 3))
}
struct Profile<'a> {
    data: &'a [u8],
    model: Model,
    id: u32,
    options: ParseOptions,
    composition: &'a [(u8, u8)],
    interval: u64,
    cursor: usize,
    tick: u32,
    marker: u32,
}
impl Profile<'_> {
    fn decode(&mut self, channels: &[Channel], dive: &mut Dive) -> Result<()> {
        let data = self.data;
        let mut p = self.cursor;
        if self.model.group() == 2 && Reader::new(data).slice(p, 3)? != [1, 0, 0] {
            if !self.options.helo2_extra_block {
                return Err(Error::Unsupported(
                    "HelO2 extra block requires explicit policy",
                ));
            }
            Reader::new(data).slice(p, 12)?;
            p += 12;
        }
        if Reader::new(data).slice(p, 3)? != [1, 0, 0] {
            return Err(invalid("profile prefix"));
        }
        let marker = u32::from(Reader::new(data).u16_le(p + 3)?);
        if marker == 0 {
            return Err(invalid("zero initial event marker"));
        }
        p += 5;
        self.cursor = p;
        self.marker = marker;
        if channels.iter().any(|(kind, _, _)| *kind == 0x68) {
            dive.tanks.push(Tank::default());
        }
        while self.cursor < data.len() {
            self.sample(channels, dive)?;
            if self.tick == self.marker {
                self.event_block(dive)?;
            }
            if self.tick
                > u32::try_from(data.len())
                    .map_err(|_| invalid("record length"))?
                    .saturating_mul(256)
            {
                return Err(invalid("profile makes no progress"));
            }
        }
        if self.tick >= self.marker {
            return Err(invalid("missing event block"));
        }
        Ok(())
    }
    fn sample(&mut self, channels: &[Channel], dive: &mut Dive) -> Result<()> {
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(
            u64::from(self.tick)
                .checked_mul(self.interval)
                .ok_or_else(|| invalid("sample time overflow"))?,
        );
        let mut consumed = false;
        for &(kind, period, divisor) in channels {
            if period == 0 || !self.tick.is_multiple_of(u32::from(period)) {
                continue;
            }
            consumed = true;
            match kind {
                0x64 => {
                    sample.depth = Some(Depth::from_metres(
                        f64::from(Reader::new(self.data).u16_le(self.cursor)?) / divisor,
                    ));
                    self.cursor += 2;
                }
                0x68 => {
                    let raw = Reader::new(self.data).u16_le(self.cursor)?;
                    self.cursor += 2;
                    if raw != 0xffff {
                        let pressure = Pressure::from_bar(f64::from(raw) / divisor);
                        sample.pressures.push(TankPressure::new(0, pressure));
                        if let Some(tank) = dive.tanks.first_mut() {
                            if tank.begin_pressure.is_none() {
                                tank.begin_pressure = Some(pressure);
                            }
                            tank.end_pressure = Some(pressure);
                        }
                    }
                }
                _ => {
                    sample.temperature = Some(Temperature::from_celsius(
                        f64::from(i8::from_ne_bytes([Reader::new(self.data).u8(self.cursor)?]))
                            / divisor,
                    ));
                    self.cursor += 1;
                }
            }
        }
        if consumed {
            dive.samples.push(sample);
        }
        self.tick = self
            .tick
            .checked_add(1)
            .ok_or_else(|| invalid("tick overflow"))?;
        Ok(())
    }
    fn event_block(&mut self, dive: &mut Dive) -> Result<()> {
        loop {
            let code = Reader::new(self.data).u8(self.cursor)?;
            self.cursor += 1;
            if code == 1 {
                let current = u32::from(Reader::new(self.data).u16_le(self.cursor)?);
                let delta = u32::from(Reader::new(self.data).u16_le(self.cursor + 2)?);
                self.cursor += 4;
                if current != self.marker || delta == 0 {
                    return Err(invalid("event marker current/delta"));
                }
                self.marker = self
                    .marker
                    .checked_add(delta)
                    .ok_or_else(|| invalid("event marker overflow"))?;
                return Ok(());
            }
            let length = self.event_length(code)?;
            let payload = Reader::new(self.data).slice(self.cursor, length)?;
            self.cursor += length;
            let seconds = Reader::new(payload).u8(if code == 4 { 1 } else { length - 1 })?;
            if u64::from(seconds) >= self.interval {
                return Err(invalid("event seconds exceeds sample interval"));
            }
            let when =
                Duration::from_secs(u64::from(self.tick - 1) * self.interval + u64::from(seconds));
            let kind = self.event_kind(code, payload, when, dive)?;
            dive.events.push(Event::new(when, kind));
        }
    }
    fn event_length(&self, code: u8) -> Result<usize> {
        let length = match code {
            2 | 3 | 5 => 2,
            4 => 4,
            6 => {
                let uncertain = self.model.group() == 4
                    || self.model.code() == 0x1d
                    || (self.model.code() == 0x1a && self.id == 0x1872_4062);
                if uncertain {
                    if self.options.extended_gas_event.ok_or(Error::Unsupported(
                        "event 06 length requires explicit policy",
                    ))? {
                        5
                    } else {
                        4
                    }
                } else {
                    4
                }
            }
            _ => return Err(invalid("unknown event length")),
        };
        Ok(length)
    }
    fn event_kind(
        &self,
        code: u8,
        payload: &[u8],
        when: Duration,
        dive: &mut Dive,
    ) -> Result<EventKind> {
        let payload_reader = Reader::new(payload);
        let length = payload.len();
        let kind = match code {
            5 => {
                let oxygen = payload_reader.u8(0)?;
                let gas_mix = self
                    .composition
                    .iter()
                    .position(|pair| *pair == (oxygen, 0))
                    .ok_or_else(|| invalid("event gas absent from table"))?;
                EventKind::GasSwitch { gas_mix }
            }
            6 => {
                let ty = payload_reader.u8(0)?;
                let index = usize::from(ty & 15)
                    + if self.model.group() == 4 && ty & 0x80 == 0 {
                        3
                    } else {
                        0
                    };
                let expected = (payload_reader.u8(2)?, payload_reader.u8(1)?);
                if self.composition.get(index) != Some(&expected) {
                    return Err(invalid("event gas index/composition"));
                }
                // The common model has no setpoint event. Preserve ppO2 in a vendor
                // event alongside the gas switch rather than losing it.
                if length == 5 && ty & 0x80 != 0 {
                    dive.events.push(Event::new(
                        when,
                        EventKind::Vendor {
                            code: 0x06,
                            value: u32::from(payload_reader.u8(3)?),
                        },
                    ));
                }
                EventKind::GasSwitch { gas_mix: index }
            }
            _ => {
                let value = payload
                    .iter()
                    .take(if code == 4 { length } else { length - 1 })
                    .enumerate()
                    .fold(0u32, |v, (i, b)| v | (u32::from(*b) << (i * 8)));
                EventKind::Vendor {
                    code: u32::from(code),
                    value,
                }
            }
        };
        Ok(kind)
    }
}
