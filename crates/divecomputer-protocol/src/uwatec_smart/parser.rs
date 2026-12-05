use super::{Duration, MARKER, Model, Result, Vec, format, invalid, le32};
use alloc::{string::ToString, vec};
use divecomputer_core::{
    dive::{Dive, DiveMode, Event, EventKind, GasMix, Salinity, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, HeartRate, Pressure, Temperature},
};

/// Host/device correlation captured when command `1A` completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockCorrelation {
    /// Device half-second ticks returned by `1A`.
    pub device_ticks: u32,
    /// Corresponding host Unix time in milliseconds.
    pub host_unix_millis: i64,
    /// Host local UTC offset in seconds at the dive, supplied by the application.
    pub utc_offset_seconds: i32,
}
/// Legacy Smart timestamp ambiguity must be resolved by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyTime {
    /// Keep the start absent rather than guessing a clock convention.
    Unresolved,
    /// Interpret device ticks since 2000 in a supplied local time zone.
    Absolute {
        /// Offset of that local time from UTC in seconds.
        utc_offset_seconds: i32,
    },
    /// Use host/device correlation rather than a fixed epoch.
    Correlated(ClockCorrelation),
}
/// Galileo byte 43 has two documented, conflicting selection masks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GalileoSelection {
    /// Accept only flags for which both masks select the same layout.
    RequireAgreement,
    /// Variant A, mask `80`.
    Bit7,
    /// Variant B, mask `C0`.
    Bits6And7,
}
/// Explicit parser policy for documented ambiguities and resource limits.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ParseOptions {
    /// Legacy Smart clock interpretation.
    pub legacy_time: LegacyTime,
    /// Galileo trimix flag interpretation.
    pub galileo: GalileoSelection,
    /// Interpret disputed Aladin Tec 2G settings bit `200` as freedive.
    pub aladin_2g_freedive_bit: bool,
    /// Maximum emitted samples, including time-repeat records.
    /// Does not bound retained raw records or alarm events.
    pub max_samples: usize,
}
impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            legacy_time: LegacyTime::Unresolved,
            galileo: GalileoSelection::RequireAgreement,
            aladin_2g_freedive_bit: false,
            max_samples: 1_000_000,
        }
    }
}
/// Sample record preserved with its exact bytes and elapsed time.
/// This includes alarms, bearing, apnea and unknown MISC fields.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RawRecord {
    /// Offset from the beginning of the complete raw dive.
    pub offset: usize,
    /// Elapsed time before this record was processed.
    pub time: Duration,
    /// Original bytes, including prefix and length bytes.
    pub bytes: Vec<u8>,
}
/// Core dive plus lossless family data that the common model cannot represent.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ParsedDive {
    /// Converted fields with documented units.
    pub dive: Dive,
    /// Complete original header, including unassigned fields.
    pub raw_header: Vec<u8>,
    /// Every original sample record, including unknown fields.
    pub records: Vec<RawRecord>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    P,
    C,
    Z,
    A,
    A2,
    G,
    T,
}
#[derive(Clone, Copy)]
struct Layout {
    group: Group,
    size: usize,
    depth: usize,
    duration: usize,
    min_temp: usize,
    settings: Option<usize>,
    gas: Option<(usize, usize, usize)>,
    tank: Option<usize>,
}
fn layout(model: Model, data: &[u8], choice: GalileoSelection) -> Result<Layout> {
    let group = match model.code() {
        0x10 => Group::P,
        0x14 => Group::C,
        0x18 | 0x1c => Group::Z,
        0x12 => Group::A,
        0x13 => Group::A2,
        0x11 | 0x19 => {
            let flag = *data
                .get(43)
                .ok_or_else(|| invalid("Galileo layout flag truncated"))?;
            if choice == GalileoSelection::RequireAgreement && flag & 0xc0 == 0x40 {
                return Err(invalid(
                    "ambiguous Galileo layout; choose a mask explicitly",
                ));
            }
            let mask = if choice == GalileoSelection::Bits6And7 {
                0xc0
            } else {
                0x80
            };
            if flag & mask != 0 { Group::T } else { Group::G }
        }
        0x15 | 0x20 | 0x22 | 0x24 | 0x26 => Group::G,
        _ => Group::T,
    };
    let (size, depth, duration, min_temp, settings, gas, tank) = match group {
        Group::P => (92, 18, 20, 22, None, Some((24, 1, 2)), None),
        Group::C => (100, 18, 20, 22, None, Some((24, 1, 2)), Some(30)),
        Group::Z => (132, 18, 20, 22, None, Some((28, 3, 2)), Some(34)),
        Group::A => (108, 22, 24, 26, Some(52), Some((30, 1, 2)), None),
        Group::A2 => (116, 22, 26, 30, Some(60), Some((34, 3, 1)), None),
        Group::G => (152, 22, 26, 30, Some(92), Some((44, 3, 2)), Some(50)),
        Group::T => (84, 22, 26, 30, Some(68), None, None),
    };
    Ok(Layout {
        group,
        size,
        depth,
        duration,
        min_temp,
        settings,
        gas,
        tank,
    })
}
fn u16le(data: &[u8], offset: usize) -> Result<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| invalid("u16 offset overflow"))?;
    let pair: [u8; 2] = data
        .get(offset..end)
        .ok_or_else(|| invalid("truncated u16"))?
        .try_into()
        .map_err(|_| invalid("u16"))?;
    Ok(u16::from_le_bytes(pair))
}
fn temperature(data: &[u8], offset: usize) -> Result<Temperature> {
    Ok(Temperature::from_celsius(
        f64::from(i16::from_le_bytes(u16le(data, offset)?.to_le_bytes())) / 10.0,
    ))
}
fn gas(oxygen: u16, helium: u16) -> Result<GasMix> {
    if u32::from(oxygen).saturating_add(u32::from(helium)) > 100 {
        return Err(invalid("gas fractions exceed 100 percent"));
    }
    Ok(GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(f64::from(helium)),
        None,
    ))
}
fn tank(begin: u16, end: u16, gas_mix: Option<usize>) -> Option<Tank> {
    if begin == 0xffff || end == 0xffff || (begin == 0 && end == 0) {
        return None;
    }
    let mut tank = Tank::default();
    tank.gas_mix = gas_mix;
    tank.begin_pressure = Some(Pressure::from_bar(f64::from(begin) / 128.0));
    tank.end_pressure = Some(Pressure::from_bar(f64::from(end) / 128.0));
    Some(tank)
}
fn start(dive: &mut Dive, data: &[u8], group: Group, options: ParseOptions) -> Result<()> {
    let ticks = le32(data, 8)?;
    let (millis, offset) = if matches!(group, Group::P | Group::C | Group::Z) {
        match options.legacy_time {
            LegacyTime::Unresolved => return Ok(()),
            LegacyTime::Absolute { utc_offset_seconds } => (
                946_684_800_000i64
                    .checked_add(i64::from(ticks).saturating_mul(500))
                    .ok_or_else(|| invalid("absolute timestamp overflow"))?,
                utc_offset_seconds,
            ),
            LegacyTime::Correlated(c) => {
                let age = i64::from(c.device_ticks)
                    .checked_sub(i64::from(ticks))
                    .and_then(|v| v.checked_mul(500))
                    .ok_or_else(|| invalid("device clock difference"))?;
                let millis = c
                    .host_unix_millis
                    .checked_sub(age)
                    .and_then(|v| {
                        v.checked_add(i64::from(c.utc_offset_seconds).saturating_mul(1000))
                    })
                    .ok_or_else(|| invalid("correlated timestamp overflow"))?;
                (millis, c.utc_offset_seconds)
            }
        }
    } else {
        let raw = i8::from_ne_bytes([*data.get(16).ok_or_else(|| invalid("UTC offset"))?]);
        let offset = i32::from(raw).saturating_mul(900);
        (
            946_684_800_000i64
                .saturating_add(i64::from(ticks).saturating_mul(500))
                .saturating_add(i64::from(offset).saturating_mul(1000)),
            offset,
        )
    };
    jiff::tz::Offset::from_seconds(offset).map_err(|_| invalid("UTC offset range"))?;
    let timestamp =
        jiff::Timestamp::from_millisecond(millis).map_err(|_| invalid("timestamp range"))?;
    dive.start = Some(jiff::tz::Offset::UTC.to_datetime(timestamp));
    dive.utc_offset = Some(offset);
    Ok(())
}

/// Decodes the model's documented header and sample table without performing I/O.
/// Returns errors for unknown layouts, malformed records, gas fractions and sample limits.
/// Legacy start times remain absent unless the caller supplies a clock convention.
///
/// # Errors
/// Rejects malformed headers, records, ambiguous layouts, invalid gas fractions,
/// integer overflow and expansion beyond the caller's sample limit.
pub fn parse(data: &[u8], model: Model, options: ParseOptions) -> Result<ParsedDive> {
    if data.get(..4) != Some(MARKER.as_slice())
        || usize::try_from(le32(data, 4)?).ok() != Some(data.len())
    {
        return Err(invalid("dive marker or total length"));
    }
    let l = layout(model, data, options.galileo)?;
    let header = data
        .get(..l.size)
        .ok_or_else(|| invalid("model header truncated"))?;
    let settings = l
        .settings
        .map(|o| le32(header, o))
        .transpose()?
        .unwrap_or(0);
    let freedive = if l.group == Group::A {
        false
    } else if l.group == Group::A2 {
        options.aladin_2g_freedive_bit && settings & 0x200 != 0
    } else {
        settings & 0x80 != 0
    };
    let density = if settings & 0x0010_0000 != 0 {
        1025.0
    } else {
        1000.0
    };
    let mut dive = Dive::default();
    dive.device.brand = Some("Uwatec / Scubapro".to_string());
    dive.device.model = Some(format!("Smart family {:02X}", model.code()));
    dive.duration = Some(Duration::from_secs(
        u64::from(u16le(header, l.duration)?).saturating_mul(60),
    ));
    dive.max_depth = Some(Depth::from_metres(
        f64::from(u16le(header, l.depth)?) * 10.0 / density,
    ));
    dive.min_temperature = Some(temperature(header, l.min_temp)?);
    if matches!(l.group, Group::A | Group::A2 | Group::G | Group::T) {
        dive.max_temperature = Some(temperature(header, 28)?);
    }
    dive.water_density = Some(density);
    dive.salinity = Some(if settings & 0x0010_0000 != 0 {
        Salinity::Salt
    } else {
        Salinity::Fresh
    });
    dive.mode = l.settings.map(|_| {
        if freedive {
            DiveMode::Freedive
        } else if settings & 0x1000 != 0 {
            DiveMode::Gauge
        } else {
            DiveMode::OpenCircuit
        }
    });
    start(&mut dive, header, l.group, options)?;
    let slots = header_slots(header, l, &mut dive, freedive)?;
    let mut state = State {
        depth: 0,
        heart_rate: 0,
        reference: None,
        temperature: None,
        pressure: None,
        active_tank: 0,
        rbt: 99,
        rbt_seen: false,
        time: 0,
        interval: if freedive { 1 } else { 4 },
        density,
        max_samples: options.max_samples,
        gas_slots: slots.gases,
        tank_slots: slots.tanks,
        active_gas: None,
    };
    state.collect_metadata(data, l, &mut dive, freedive)?;
    let mut records = Vec::new();
    let mut cursor = l.size;
    while cursor < data.len() {
        let offset = cursor;
        let time = Duration::from_secs(state.time);
        let record = decode(data, &mut cursor, l.group)?;
        state.apply(record, &mut dive, l.group, freedive)?;
        records.push(RawRecord {
            offset,
            time,
            bytes: data
                .get(offset..cursor)
                .ok_or_else(|| invalid("record bytes"))?
                .to_vec(),
        });
    }
    Ok(ParsedDive {
        dive,
        raw_header: header.to_vec(),
        records,
    })
}

struct HeaderSlots {
    gases: [Option<usize>; 16],
    tanks: [Option<usize>; 16],
}

fn header_slots(header: &[u8], l: Layout, dive: &mut Dive, freedive: bool) -> Result<HeaderSlots> {
    let mut gas_slots = [None; 16];
    let mut tank_slots = [None; 16];
    if let Some((base, count, width)) = l.gas {
        for slot in 0usize..count {
            let offset = base
                .checked_add(slot.saturating_mul(width))
                .ok_or_else(|| invalid("gas offset"))?;
            let oxygen = if width == 1 {
                u16::from(*header.get(offset).ok_or_else(|| invalid("gas byte"))?)
            } else {
                u16le(header, offset)?
            };
            if oxygen != 0 {
                *gas_slots.get_mut(slot).ok_or_else(|| invalid("gas slot"))? =
                    Some(dive.gas_mixes.len());
                dive.gas_mixes.push(gas(oxygen, 0)?);
            }
            if let Some(base) = l.tank.filter(|_| !freedive) {
                let (begin, end) = if l.group == Group::G {
                    (
                        base.saturating_add(6)
                            .saturating_add(slot.saturating_mul(2)),
                        base.saturating_add(slot.saturating_mul(2)),
                    )
                } else {
                    let b = base.saturating_add(slot.saturating_mul(4));
                    (b, b.saturating_add(2))
                };
                if let Some(t) = tank(
                    u16le(header, begin)?,
                    u16le(header, end)?,
                    *gas_slots.get(slot).ok_or_else(|| invalid("gas slot"))?,
                ) {
                    *tank_slots
                        .get_mut(slot)
                        .ok_or_else(|| invalid("tank slot"))? = Some(dive.tanks.len());
                    dive.tanks.push(t);
                }
            }
        }
    }
    Ok(HeaderSlots {
        gases: gas_slots,
        tanks: tank_slots,
    })
}

#[derive(Clone, Copy)]
enum Kind {
    DepthDelta,
    DepthAbsolute,
    TemperatureDelta,
    TemperatureAbsolute,
    PressureDelta,
    PressureAbsolute(usize),
    RbtDelta,
    RbtAbsolute,
    Repeat,
    Alarm(u8),
    HeartDelta,
    HeartAbsolute,
    Bearing,
    Apnea,
    Misc,
    Combined,
}
#[derive(Clone, Copy)]
struct Record<'a> {
    kind: Kind,
    value: u32,
    bits: u8,
    payload: &'a [u8],
}
fn take<'a>(data: &'a [u8], cursor: &mut usize, count: usize) -> Result<&'a [u8]> {
    let end = cursor
        .checked_add(count)
        .ok_or_else(|| invalid("sample cursor overflow"))?;
    let result = data
        .get(*cursor..end)
        .ok_or_else(|| invalid("truncated sample record"))?;
    *cursor = end;
    Ok(result)
}
fn byte(data: &[u8], cursor: &mut usize) -> Result<u8> {
    take(data, cursor, 1)?
        .first()
        .copied()
        .ok_or_else(|| invalid("sample byte"))
}
fn decode<'a>(data: &'a [u8], cursor: &mut usize, group: Group) -> Result<Record<'a>> {
    let first = byte(data, cursor)?;
    if matches!(group, Group::G | Group::T) {
        decode_byte(data, cursor, first)
    } else {
        decode_unary(data, cursor, first, group)
    }
}
fn decode_byte<'a>(data: &'a [u8], cursor: &mut usize, first: u8) -> Result<Record<'a>> {
    use Kind::{
        Alarm, Apnea, Bearing, DepthAbsolute, DepthDelta, HeartAbsolute, HeartDelta, Misc,
        PressureAbsolute, PressureDelta, RbtAbsolute, RbtDelta, Repeat, TemperatureAbsolute,
        TemperatureDelta,
    };
    let (kind, extra, bits, value) = match first {
        0x00..=0x7f => (DepthDelta, 0, 7, u32::from(first & 0x7f)),
        0x80..=0x9f => (RbtDelta, 0, 5, u32::from(first & 31)),
        0xa0..=0xaf => (PressureDelta, 0, 4, u32::from(first & 15)),
        0xb0..=0xbf => (TemperatureDelta, 0, 4, u32::from(first & 15)),
        0xc0..=0xcf => (Repeat, 0, 4, u32::from(first & 15)),
        0xd0..=0xdf => (HeartDelta, 0, 4, u32::from(first & 15)),
        0xe0..=0xef => (Alarm(0), 0, 4, u32::from(first & 15)),
        0xf0 => (Alarm(1), 1, 8, 0),
        0xf1 => (DepthAbsolute, 2, 16, 0),
        0xf2 => (RbtAbsolute, 1, 8, 0),
        0xf3 => (TemperatureAbsolute, 2, 16, 0),
        0xf4..=0xf6 => (
            PressureAbsolute(usize::from(first.saturating_sub(0xf4))),
            2,
            16,
            0,
        ),
        0xf7 => (HeartAbsolute, 1, 8, 0),
        0xf8 => (Bearing, 2, 16, 0),
        0xf9 => (Alarm(2), 1, 8, 0),
        0xfa => {
            return Ok(Record {
                kind: Apnea,
                value: 0,
                bits: 0,
                payload: take(data, cursor, 8)?,
            });
        }
        0xfb => {
            let len = byte(data, cursor)?;
            if len == 0 {
                return Err(invalid("zero MISC length"));
            }
            return Ok(Record {
                kind: Misc,
                value: 0,
                bits: 0,
                payload: take(data, cursor, usize::from(len.saturating_sub(1)))?,
            });
        }
        _ => return Err(invalid("invalid byte sample prefix")),
    };
    finish_record(data, cursor, kind, extra, bits, value)
}
fn decode_unary<'a>(
    data: &'a [u8],
    cursor: &mut usize,
    first: u8,
    group: Group,
) -> Result<Record<'a>> {
    use Kind::{
        Alarm, Combined, DepthAbsolute, DepthDelta, PressureAbsolute, PressureDelta, RbtAbsolute,
        RbtDelta, Repeat, TemperatureAbsolute, TemperatureDelta,
    };
    let mut prefix = first;
    let mut ones = first.leading_ones();
    if ones == 8 {
        prefix = byte(data, cursor)?;
        ones = ones.saturating_add(prefix.leading_ones());
    }
    if group == Group::C && ones > 11 {
        return Err(invalid("invalid U3 prefix"));
    }
    let residual = 7u8
        .checked_sub(u8::try_from(ones % 8).map_err(|_| invalid("prefix width"))?)
        .ok_or_else(|| invalid("unterminated unary prefix"))?;
    let leftover = u32::from(
        prefix
            & (1u8
                .checked_shl(u32::from(residual))
                .unwrap_or(0)
                .saturating_sub(1)),
    );
    let (kind, extra, bits, ignore) = if matches!(group, Group::P | Group::A | Group::A2) {
        match ones {
            0 => (DepthDelta, 0, 7, false),
            1 => (TemperatureDelta, 0, 6, false),
            2 => (Repeat, 0, 5, false),
            3 => (Alarm(0), 0, 4, false),
            4 => (DepthDelta, 1, 11, false),
            5 => (TemperatureDelta, 1, 10, false),
            6 => (DepthAbsolute, 2, 16, true),
            7 => (TemperatureAbsolute, 2, 16, true),
            8 if group != Group::P => (Alarm(1), 0, 7, false),
            _ => return Err(invalid("invalid U1/U2 prefix")),
        }
    } else {
        match ones {
            0 => (Combined, 1, 15, false),
            1 => (RbtDelta, 0, 6, false),
            2 => (TemperatureDelta, 0, 5, false),
            3 => (PressureDelta, 1, 12, false),
            4 => (DepthDelta, 1, 11, false),
            5 => (TemperatureDelta, 1, 10, false),
            6 => (Alarm(0), 1, 8, true),
            7 => (Repeat, 1, 8, true),
            8 => (DepthAbsolute, 2, 16, true),
            9 if group == Group::C => (PressureAbsolute(0), 2, 16, true),
            10 if group == Group::C => (TemperatureAbsolute, 2, 16, true),
            11 if group == Group::C => (RbtAbsolute, 1, 8, true),
            9 => (TemperatureAbsolute, 2, 16, true),
            10..=12 => (
                PressureAbsolute(
                    usize::try_from(ones.saturating_sub(10)).map_err(|_| invalid("tank prefix"))?,
                ),
                2,
                16,
                true,
            ),
            13 => (RbtAbsolute, 1, 8, true),
            _ => return Err(invalid("invalid U3/U4 prefix")),
        }
    };
    finish_record(
        data,
        cursor,
        kind,
        extra,
        bits,
        if ignore { 0 } else { leftover },
    )
}
fn finish_record<'a>(
    data: &'a [u8],
    cursor: &mut usize,
    kind: Kind,
    extra: usize,
    bits: u8,
    mut value: u32,
) -> Result<Record<'a>> {
    for b in take(data, cursor, extra)? {
        value = value
            .checked_shl(8)
            .and_then(|v| v.checked_add(u32::from(*b)))
            .ok_or_else(|| invalid("sample integer overflow"))?;
    }
    Ok(Record {
        kind,
        value,
        bits,
        payload: &[],
    })
}
fn signed(value: u32, bits: u8) -> Result<i32> {
    let shift = 1i64
        .checked_shl(u32::from(bits))
        .ok_or_else(|| invalid("signed bit width"))?;
    let value = if i64::from(value) & (shift / 2) != 0 {
        i64::from(value)
            .checked_sub(shift)
            .ok_or_else(|| invalid("signed value"))?
    } else {
        i64::from(value)
    };
    i32::try_from(value).map_err(|_| invalid("signed range"))
}
fn add(current: i32, delta: i32) -> Result<i32> {
    current
        .checked_add(delta)
        .ok_or_else(|| invalid("sample delta overflow"))
}
struct State {
    depth: i32,
    heart_rate: u8,
    reference: Option<i32>,
    temperature: Option<i32>,
    pressure: Option<i32>,
    active_tank: usize,
    rbt: i32,
    rbt_seen: bool,
    time: u64,
    interval: u64,
    density: f64,
    max_samples: usize,
    gas_slots: [Option<usize>; 16],
    tank_slots: [Option<usize>; 16],
    active_gas: Option<usize>,
}
impl State {
    fn collect_metadata(
        &mut self,
        data: &[u8],
        layout: Layout,
        dive: &mut Dive,
        freedive: bool,
    ) -> Result<()> {
        // MISC definitions can follow samples referring to their gas/tank slots.
        let mut cursor = layout.size;
        while cursor < data.len() {
            let record = decode(data, &mut cursor, layout.group)?;
            if matches!(record.kind, Kind::Misc) {
                self.apply(record, dive, layout.group, freedive)?;
            }
        }
        Ok(())
    }
    fn heart(&mut self, record: &Record<'_>) -> Result<()> {
        let value = if matches!(record.kind, Kind::HeartDelta) {
            add(
                i32::from(self.heart_rate),
                signed(record.value, record.bits)?,
            )?
        } else {
            i32::try_from(record.value).map_err(|_| invalid("heart rate range"))?
        };
        self.heart_rate = u8::try_from(value).map_err(|_| invalid("heart rate range"))?;
        Ok(())
    }
    fn emit(&mut self, dive: &mut Dive) -> Result<()> {
        if dive.samples.len() >= self.max_samples {
            return Err(invalid("sample count limit"));
        }
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(self.time);
        sample.heart_rate = HeartRate::from_beats_per_minute(u16::from(self.heart_rate));
        let relative = self
            .depth
            .checked_sub(self.reference.unwrap_or(0))
            .ok_or_else(|| invalid("depth reference overflow"))?;
        sample.depth = Some(Depth::from_metres(
            f64::from(relative) * 20.0 / self.density,
        ));
        sample.temperature = self
            .temperature
            .map(|t| Temperature::from_celsius(f64::from(t) / 2.5));
        if self.rbt_seen && self.rbt >= 0 {
            sample.gas_time_remaining = Some(Duration::from_secs(
                u64::try_from(self.rbt)
                    .map_err(|_| invalid("RBT"))?
                    .saturating_mul(60),
            ));
        }
        if let Some(raw) = self
            .pressure
            .filter(|_| dive.mode != Some(DiveMode::Freedive))
        {
            if raw < 0 {
                return Err(invalid("negative tank pressure"));
            }
            let slot = self
                .tank_slots
                .get_mut(self.active_tank)
                .ok_or_else(|| invalid("tank slot out of range"))?;
            let index = if let Some(index) = *slot {
                index
            } else {
                let index = dive.tanks.len();
                let mut tank = Tank::default();
                tank.gas_mix = *self
                    .gas_slots
                    .get(self.active_tank)
                    .ok_or_else(|| invalid("tank gas slot"))?;
                dive.tanks.push(tank);
                *slot = Some(index);
                index
            };
            sample.pressures = vec![TankPressure::new(
                index,
                Pressure::from_bar(f64::from(raw) / 4.0),
            )];
        }
        dive.samples.push(sample);
        self.time = self
            .time
            .checked_add(self.interval)
            .ok_or_else(|| invalid("sample time overflow"))?;
        Ok(())
    }
    fn switch(&mut self, slot: usize, dive: &mut Dive) -> Result<()> {
        let index = *self
            .gas_slots
            .get(slot)
            .ok_or_else(|| invalid("active gas slot out of range"))?;
        if let Some(index) = index {
            if self.active_gas != Some(index) {
                dive.events.push(Event::new(
                    Duration::from_secs(self.time),
                    EventKind::GasSwitch { gas_mix: index },
                ));
                self.active_gas = Some(index);
            }
        }
        Ok(())
    }
    fn apply_misc(&mut self, payload: &[u8], dive: &mut Dive, freedive: bool) -> Result<()> {
        if let Some(subtype @ 0x20..=0x29) = payload.first().copied() {
            if payload.len() < 15 {
                return Err(invalid("gas MISC requires length at least 16"));
            }
            let slot = usize::from(subtype.saturating_sub(0x20));
            let oxygen = u16le(payload, 1)?;
            let helium = u16le(payload, 3)?;
            let index = if oxygen != 0 || helium != 0 {
                let mix = gas(oxygen, helium)?;
                let target = self
                    .gas_slots
                    .get_mut(slot)
                    .ok_or_else(|| invalid("MISC gas slot"))?;
                if let Some(index) = *target {
                    *dive
                        .gas_mixes
                        .get_mut(index)
                        .ok_or_else(|| invalid("gas mapping"))? = mix;
                    Some(index)
                } else {
                    let index = dive.gas_mixes.len();
                    dive.gas_mixes.push(mix);
                    *target = Some(index);
                    Some(index)
                }
            } else {
                None
            };
            if !freedive {
                if let Some(t) = tank(u16le(payload, 5)?, u16le(payload, 7)?, index) {
                    let target = self
                        .tank_slots
                        .get_mut(slot)
                        .ok_or_else(|| invalid("MISC tank slot"))?;
                    if let Some(index) = *target {
                        *dive
                            .tanks
                            .get_mut(index)
                            .ok_or_else(|| invalid("tank mapping"))? = t;
                    } else {
                        *target = Some(dive.tanks.len());
                        dive.tanks.push(t);
                    }
                }
            }
        }
        Ok(())
    }
    fn apply(
        &mut self,
        r: Record<'_>,
        dive: &mut Dive,
        group: Group,
        freedive: bool,
    ) -> Result<()> {
        use Kind::{
            Alarm, Apnea, Bearing, Combined, DepthAbsolute, DepthDelta, HeartAbsolute, HeartDelta,
            Misc, PressureAbsolute, PressureDelta, RbtAbsolute, RbtDelta, Repeat,
            TemperatureAbsolute, TemperatureDelta,
        };
        match r.kind {
            DepthDelta => {
                self.depth = add(self.depth, signed(r.value, r.bits)?)?;
                self.emit(dive)?;
            }
            DepthAbsolute => {
                self.depth = i32::try_from(r.value).map_err(|_| invalid("depth range"))?;
                if self.reference.is_none() {
                    self.reference = Some(self.depth);
                }
                self.emit(dive)?;
            }
            TemperatureDelta => {
                self.temperature = Some(add(
                    self.temperature.unwrap_or(0),
                    signed(r.value, r.bits)?,
                )?);
            }
            TemperatureAbsolute => self.temperature = Some(signed(r.value, r.bits)?),
            PressureDelta => {
                self.pressure = Some(add(self.pressure.unwrap_or(0), signed(r.value, r.bits)?)?);
            }
            PressureAbsolute(slot) => {
                let (slot, value) = if group == Group::T {
                    (
                        usize::try_from(r.value >> 12).map_err(|_| invalid("tank slot"))?,
                        r.value & 0xfff,
                    )
                } else {
                    (slot, r.value)
                };
                self.active_tank = slot;
                if !freedive {
                    self.pressure =
                        Some(i32::try_from(value).map_err(|_| invalid("pressure range"))?);
                }
                self.switch(slot, dive)?;
            }
            RbtDelta => {
                self.rbt = add(self.rbt, signed(r.value, r.bits)?)?;
                self.rbt_seen = true;
            }
            RbtAbsolute => {
                self.rbt = i32::try_from(r.value).map_err(|_| invalid("RBT range"))?;
                self.rbt_seen = true;
            }
            Repeat => {
                for _ in 0..r.value {
                    self.emit(dive)?;
                }
            }
            Combined => {
                self.pressure = Some(add(self.pressure.unwrap_or(0), signed(r.value >> 8, 7)?)?);
                self.depth = add(self.depth, signed(r.value & 255, 8)?)?;
                self.emit(dive)?;
            }
            Alarm(which) => {
                if which == 0
                    && ((matches!(group, Group::G | Group::T) && r.value & 8 != 0)
                        || (matches!(group, Group::A | Group::A2) && r.value & 4 != 0))
                {
                    dive.events.push(Event::new(
                        Duration::from_secs(self.time),
                        EventKind::Bookmark { heading: None },
                    ));
                }
                if which == 1 && group == Group::A2 {
                    self.switch(
                        usize::try_from((r.value >> 3) & 3).map_err(|_| invalid("gas slot"))?,
                        dive,
                    )?;
                }
                if which == 1 && matches!(group, Group::G | Group::T) {
                    self.switch(
                        usize::try_from((r.value >> 5) & 3).map_err(|_| invalid("gas slot"))?,
                        dive,
                    )?;
                }
                if which == 2 && group == Group::T {
                    self.switch(
                        usize::try_from(r.value >> 4).map_err(|_| invalid("gas slot"))?,
                        dive,
                    )?;
                }
            }
            Misc => self.apply_misc(r.payload, dive, freedive)?,
            HeartDelta | HeartAbsolute => self.heart(&r)?,
            Bearing | Apnea => {} // Exact values retained in RawRecord; no invented common-model units.
        }
        Ok(())
    }
}
