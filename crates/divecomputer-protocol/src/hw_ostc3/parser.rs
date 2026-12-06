//! Pure OSTC versions20..24 header/profile decoding.
use super::{invalid, u24};
use alloc::vec::Vec;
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
/// Header family selects the version-byte location before any record is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogFamily {
    /// Original PIC18 OSTC, versions20/21 at byte2.
    Legacy,
    /// Frog version22 at byte8.
    Frog,
    /// `hwOS` versions23/24 at byte8.
    HwOs,
    /// OSTC4/5 version24, packed firmware and diluent numbering.
    Ostc4Or5,
}
/// Explicit choice for computing a start timestamp from an older end timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatePolicy {
    /// Use total duration rounded down to whole minutes on21..23.
    TotalRoundedMinutes,
    /// Subtract the min/second dive-time header field on all versions.
    DiveTime,
}
/// Tank pressure units differ between documentation and existing devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressureUnit {
    /// One raw unit is one bar.
    Bar,
    /// One raw unit is0.1bar.
    Decibar,
}
/// Choices for genuine ambiguities and known firmware bugs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParseOptions {
    /// Required to compute start time on versions20..23.
    pub date_policy: Option<DatePolicy>,
    /// Required when an active tank-pressure field is present. Sport10.40..10.50
    /// always uses decibar, as explicitly documented in the family format.
    pub tank_pressure_unit: Option<PressureUnit>,
    /// Apply the documented `hwOS` `ppO2`-divisor bug workaround only on affected
    /// firmware: Tech3.03..3.08 or Sport10.57..10.63.
    pub tolerate_missing_ppo2: bool,
    /// Suppress the uncertain OSTC4/5 GNSS placeholder pair8.99,47.77.
    pub suppress_gnss_placeholder: bool,
}
/// Parses a complete record with conservative ambiguity defaults.
/// # Errors
/// Older end-time records require an explicit date policy through [`parse_with_options`].
/// Tank fields require an explicit pressure-unit choice. Malformed records fail.
pub fn parse(family: LogFamily, data: &[u8]) -> Result<Dive> {
    parse_with_options(family, data, ParseOptions::default())
}
/// Decodes headers and length-delimited samples. Unknown trailing sample bytes and
/// unknown divisor types retain their raw bytes in the caller's original record.
/// # Errors
/// Rejects wrong family/version/markers, truncated headers/events/fields, invalid
/// dates/gases/modes, zero intervals and unsupported ambiguous conversion choices.
pub fn parse_with_options(family: LogFamily, data: &[u8], options: ParseOptions) -> Result<Dive> {
    if data.len() > 0x0020_0100 {
        return Err(invalid("log exceeds profile ring"));
    }
    let header = Header::new(family, data)?;
    let mut dive = header.dive(options)?;
    let gas_map = header.gases(&mut dive)?;
    let profile = data
        .get(header.size..)
        .ok_or_else(|| invalid("profile offset"))?;
    if profile.is_empty() {
        return Ok(dive);
    }
    if !profile.ends_with(&[0xfd, 0xfd]) {
        return Err(invalid("profile end marker"));
    }
    if profile == [0xfd, 0xfd] {
        return Ok(dive);
    }
    if profile == [8, 0, 0, 0xfd, 0xfd] {
        if header.modern()
            && u24(header.r, 9)? != if family == LogFamily::Ostc4Or5 { 11 } else { 8 }
        {
            return Err(invalid("empty profile repeated length"));
        }
        return Ok(dive);
    }
    let (fields, interval, cursor) = header.fields(profile)?;
    let mut decoder = LogDecoder {
        header,
        options,
        profile,
        fields,
        interval,
        cursor,
        sample_number: 0,
        gas_map,
        active_gas: None,
        setpoint: None,
        disable_ppo2: false,
    };
    decoder.initial(&mut dive)?;
    decoder.decode(&mut dive)?;
    Ok(dive)
}
struct Header<'a> {
    r: Reader<'a>,
    family: LogFamily,
    version: u8,
    size: usize,
}
impl<'a> Header<'a> {
    fn new(family: LogFamily, data: &'a [u8]) -> Result<Self> {
        let r = Reader::new(data);
        let version = r.u8(if family == LogFamily::Legacy { 2 } else { 8 })?;
        let valid = match family {
            LogFamily::Legacy => matches!(version, 0x20 | 0x21),
            LogFamily::Frog => version == 0x22,
            LogFamily::HwOs => matches!(version, 0x23 | 0x24),
            LogFamily::Ostc4Or5 => version == 0x24,
        };
        if !valid {
            return Err(Error::Unsupported("OSTC log version/family"));
        }
        let size = match version {
            0x20 => 47,
            0x21 => 57,
            _ => 256,
        };
        r.slice(0, size)?;
        if r.slice(0, 2)? != [0xfa, 0xfa]
            || (version == 0x21 && r.slice(55, 2)? != [0xfb, 0xfb])
            || (version >= 0x23 && r.slice(254, 2)? != [0xfb, 0xfb])
        {
            return Err(invalid("log header markers"));
        }
        Ok(Self {
            r,
            family,
            version,
            size,
        })
    }
    fn modern(&self) -> bool {
        self.version >= 0x23
    }
    fn duration(&self) -> Result<u64> {
        let at = if self.modern() {
            19
        } else if self.version == 0x22 {
            16
        } else {
            10
        };
        let seconds = self.r.u8(at + 2)?;
        if seconds >= 60 {
            return Err(invalid("header duration seconds"));
        }
        Ok(u64::from(self.r.u16_le(at)?) * 60 + u64::from(seconds))
    }
    fn mode(&self) -> Result<DiveMode> {
        let raw = if self.modern() {
            self.r.u8(82)?
        } else if self.version == 0x21 {
            match self.r.u8(51)? {
                0 | 4 => 0,
                1 => 2,
                2 | 5 => 1,
                3 => 3,
                6 => 4,
                _ => return Err(invalid("legacy mode")),
            }
        } else if self.version == 0x22 {
            match self.r.u8(51)? {
                0 | 1 => 0,
                2 => 3,
                _ => return Err(invalid("Frog mode")),
            }
        } else {
            0
        };
        match raw {
            0 => Ok(DiveMode::OpenCircuit),
            1 => Ok(DiveMode::ClosedCircuit),
            2 => Ok(DiveMode::Gauge),
            3 => Ok(DiveMode::Freedive),
            4 => Ok(DiveMode::SemiClosed),
            _ => Err(invalid("dive mode")),
        }
    }
    fn firmware(&self) -> Result<u16> {
        self.r.u16_be(if self.modern() { 48 } else { 32 })
    }
    fn dive(&self, options: ParseOptions) -> Result<Dive> {
        let mut dive = Dive::default();
        dive.device.brand = Some("Heinrichs Weikamp".into());
        let at = if self.modern() {
            12
        } else if self.version == 0x22 {
            9
        } else {
            3
        };
        let cv = |p| -> Result<i8> {
            i8::try_from(self.r.u8(p)?).map_err(|_| invalid("date component"))
        };
        let (year, month, day) = if self.modern() {
            (self.r.u8(at)?, cv(at + 1)?, cv(at + 2)?)
        } else {
            (self.r.u8(at + 2)?, cv(at)?, cv(at + 1)?)
        };
        let timestamp = jiff::civil::DateTime::new(
            2000 + i16::from(year),
            month,
            day,
            cv(at + 3)?,
            cv(at + 4)?,
            0,
            0,
        )
        .map_err(|_| invalid("local timestamp"))?;
        let duration = self.duration()?;
        dive.start = Some(if self.version == 0x24 {
            timestamp
        } else {
            let policy = options.date_policy.ok_or(Error::Unsupported(
                "OSTC end timestamp requires date policy",
            ))?;
            let subtract = if policy == DatePolicy::TotalRoundedMinutes && self.version >= 0x21 {
                u64::from(self.r.u16_le(if self.modern() { 75 } else { 47 })?) / 60 * 60
            } else {
                duration
            };
            timestamp
                .checked_sub(jiff::SignedDuration::from_secs(
                    i64::try_from(subtract).map_err(|_| invalid("date subtraction"))?,
                ))
                .map_err(|_| invalid("start timestamp range"))?
        });
        dive.duration = Some(Duration::from_secs(duration));
        let base = if self.modern() {
            17
        } else if self.version == 0x22 {
            14
        } else {
            8
        };
        dive.max_depth = Some(Depth::from_metres(f64::from(self.r.u16_le(base)?) / 100.0));
        let temp = self.r.u16_le(base + 5)?;
        dive.min_temperature = Some(Temperature::from_celsius(
            f64::from(i16::from_le_bytes(temp.to_le_bytes())) / 10.0,
        ));
        dive.surface_pressure = Some(Pressure::from_millibar(f64::from(self.r.u16_le(base + 7)?)));
        if self.version >= 0x21 {
            dive.avg_depth = Some(Depth::from_metres(
                f64::from(self.r.u16_le(if self.modern() { 73 } else { 45 })?) / 100.0,
            ));
        }
        dive.mode = Some(self.mode()?);
        if self.modern() {
            dive.number = Some(u32::from(self.r.u16_le(80)?));
        } else if self.version == 0x22 {
            dive.number = Some(u32::from(self.r.u16_le(52)?));
        }
        self.settings(&mut dive)?;
        Ok(dive)
    }
    fn settings(&self, dive: &mut Dive) -> Result<()> {
        let salinity = self.r.u8(if self.modern() { 70 } else { 43 })?;
        let density = if self.modern() {
            if salinity > 5 {
                return Err(invalid("salinity setting"));
            }
            1000.0 + f64::from(salinity) * 10.0
        } else {
            if !(100..=104).contains(&salinity) {
                return Err(invalid("legacy salinity"));
            }
            f64::from(salinity) * 10.0
        };
        dive.water_density = Some(density);
        let deco = if self.modern() {
            self.r.u8(79)?
        } else if self.version == 0x21 {
            match self.r.u8(51)? {
                0 | 2 => 0,
                4..=6 => 1,
                _ => 255,
            }
        } else if self.version == 0x22 {
            self.r.u8(51)?
        } else {
            255
        };
        let gf = if self.modern() { 77 } else { 49 };
        dive.deco_model = match deco {
            0 => Some(DecoModel::Buhlmann {
                gf_low: 100,
                gf_high: 100,
            }),
            1 => Some(DecoModel::Buhlmann {
                gf_low: self.r.u8(gf)?,
                gf_high: self.r.u8(gf + 1)?,
            }),
            2 if self.family == LogFamily::Ostc4Or5 => Some(DecoModel::Vpm {
                conservatism: self.r.u8(77)?,
                gfs_gradient_factor: None,
            }),
            _ => None,
        };
        Ok(())
    }
    fn gases(&self, dive: &mut Dive) -> Result<[Option<usize>; 5]> {
        let mut map = [None; 5];
        if matches!(dive.mode, Some(DiveMode::Gauge | DiveMode::Freedive)) {
            return Ok(map);
        }
        let count = if self.version == 0x22 { 3 } else { 5 };
        for (slot, mapped) in map.iter_mut().enumerate().take(count) {
            let (oxygen, helium, enabled) = if self.modern() {
                let p = 28 + slot * 4;
                (self.r.u8(p)?, self.r.u8(p + 1)?, self.r.u8(p + 3)? != 0)
            } else if self.version == 0x22 {
                (self.r.u8(25 + slot * 2)?, 0, true)
            } else {
                (
                    self.r.u8(19 + slot * 2)?,
                    self.r.u8(20 + slot * 2)?,
                    self.version == 0x20 || self.r.u8(53)? & (1 << slot) != 0,
                )
            };
            if enabled {
                *mapped = Some(add_gas(
                    dive,
                    oxygen,
                    helium,
                    if matches!(
                        dive.mode,
                        Some(DiveMode::ClosedCircuit | DiveMode::SemiClosed)
                    ) {
                        GasUsage::Diluent
                    } else {
                        GasUsage::OpenCircuit
                    },
                )?);
            }
        }
        Ok(map)
    }
    fn fields(&self, profile: &[u8]) -> Result<(Vec<Field>, u64, usize)> {
        let mut fields = Vec::new();
        if self.modern() {
            let own = u24(Reader::new(profile), 0)?;
            let expected = u24(self.r, 9)?;
            if own.checked_add(if self.family == LogFamily::Ostc4Or5 {
                3
            } else {
                0
            }) != Some(expected)
            {
                return Err(invalid("profile/header repeated length"));
            }
        }
        let (interval, cursor) = if self.modern() {
            let r = Reader::new(profile);
            let interval = u64::from(r.u8(3)?);
            let n = usize::from(r.u8(4)?);
            r.slice(5, n * 3)?;
            for k in 0..n {
                let p = 5 + k * 3;
                fields.push(Field {
                    kind: r.u8(p)?,
                    size: usize::from(r.u8(p + 1)?),
                    divisor: u32::from(r.u8(p + 2)?),
                });
            }
            (interval, 5 + n * 3)
        } else {
            for kind in 0..6 {
                let value = self.r.u8(37 + kind)?;
                fields.push(Field {
                    kind: u8::try_from(kind).map_err(|_| invalid("field kind"))?,
                    size: usize::from(value >> 4),
                    divisor: u32::from(value & 15),
                });
            }
            (u64::from(self.r.u8(36)?), 0)
        };
        if interval == 0 {
            return Err(invalid("zero sample interval"));
        }
        for field in &fields {
            if field.divisor != 0
                && !match field.kind {
                    0 | 1 | 6 => field.size == 2,
                    2 => field.size == 1,
                    3 => matches!(field.size, 3 | 9),
                    4 => field.size == 15,
                    5 => matches!(field.size, 1 | 2),
                    _ => field.size != 0,
                }
            {
                return Err(invalid("extended field size"));
            }
        }
        Ok((fields, interval, cursor))
    }
}
struct Field {
    kind: u8,
    size: usize,
    divisor: u32,
}
struct SampleBytes<'a> {
    data: &'a [u8],
    cursor: usize,
}
impl<'a> SampleBytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let part = Reader::new(self.data).slice(self.cursor, n)?;
        self.cursor += n;
        Ok(part)
    }
    fn byte(&mut self) -> Result<u8> {
        Reader::new(self.take(1)?).u8(0)
    }
    fn word(&mut self) -> Result<u16> {
        Reader::new(self.take(2)?).u16_le(0)
    }
    fn remaining(&self) -> usize {
        self.data.len() - self.cursor
    }
}
struct LogDecoder<'a> {
    header: Header<'a>,
    options: ParseOptions,
    profile: &'a [u8],
    fields: Vec<Field>,
    interval: u64,
    cursor: usize,
    sample_number: u32,
    gas_map: [Option<usize>; 5],
    active_gas: Option<usize>,
    setpoint: Option<Pressure>,
    disable_ppo2: bool,
}
impl LogDecoder<'_> {
    fn initial(&mut self, dive: &mut Dive) -> Result<()> {
        let mut initial = None;
        if self.header.modern() {
            for slot in 0..5 {
                if self.header.r.u8(28 + slot * 4 + 3)? == 1 {
                    initial = self.gas_map.get(slot).copied().flatten();
                    break;
                }
            }
            if dive.mode == Some(DiveMode::ClosedCircuit) {
                self.setpoint = Some(Pressure::from_bar(f64::from(self.header.r.u8(60)?) / 100.0));
            }
        } else {
            let n = self.header.r.u8(31)?;
            if n != 0xff {
                initial = self.map_gas(n, dive)?;
            }
        }
        self.active_gas = initial;
        if let Some(gas_mix) = initial {
            dive.events
                .push(Event::new(Duration::ZERO, EventKind::GasSwitch { gas_mix }));
        }
        Ok(())
    }
    fn map_gas(&self, number: u8, dive: &Dive) -> Result<Option<usize>> {
        let n = if self.header.family == LogFamily::Ostc4Or5
            && dive.mode == Some(DiveMode::ClosedCircuit)
            && (6..=10).contains(&number)
        {
            number - 5
        } else {
            number
        };
        let slot = n.checked_sub(1).ok_or_else(|| invalid("gas number zero"))?;
        self.gas_map
            .get(usize::from(slot))
            .copied()
            .ok_or_else(|| invalid("gas number outside header table"))
    }
    fn decode(&mut self, dive: &mut Dive) -> Result<()> {
        let end = self.profile.len() - 2;
        while self.cursor < end {
            let r = Reader::new(self.profile);
            let depth = r.u16_le(self.cursor)?;
            let flag = r.u8(self.cursor + 2)?;
            self.cursor += 3;
            let n = usize::from(flag & 0x7f);
            let payload = r.slice(self.cursor, n)?;
            self.cursor += n;
            if self.cursor > end {
                return Err(invalid("sample overlaps end marker"));
            }
            self.sample_number = self
                .sample_number
                .checked_add(1)
                .ok_or_else(|| invalid("sample count overflow"))?;
            let when = Duration::from_secs(u64::from(self.sample_number) * self.interval);
            let mut sample = Sample::default();
            sample.time = when;
            sample.depth = Some(Depth::from_metres(f64::from(depth) / 100.0));
            let mut bytes = SampleBytes {
                data: payload,
                cursor: 0,
            };
            let event = if flag & 0x80 != 0 {
                self.events(&mut bytes, dive, when)?
            } else {
                0
            };
            self.extended(&mut bytes, &mut sample, dive)?;
            if !self.header.modern() {
                if event & 0x40 != 0 {
                    self.setpoint = Some(Pressure::from_bar(f64::from(bytes.byte()?) / 100.0));
                }
                if event & 0x80 != 0 {
                    let oxygen = bytes.byte()?;
                    let helium = bytes.byte()?;
                    self.switch_manual(dive, oxygen, helium, when)?;
                }
            }
            sample.setpoint = self.setpoint;
            dive.samples.push(sample);
        }
        if self.cursor != end {
            return Err(invalid("profile cursor/end marker"));
        }
        Ok(())
    }
    fn events(
        &mut self,
        bytes: &mut SampleBytes<'_>,
        dive: &mut Dive,
        when: Duration,
    ) -> Result<u8> {
        let first = bytes.byte()?;
        let mut second = 0;
        if self.header.modern() && first & 0x80 != 0 {
            second = bytes.byte()?;
            let mut current = second;
            while current & 0x80 != 0 {
                current = bytes.byte()?;
                if current & 0x7f != 0 {
                    return Err(Error::Unsupported("unknown OSTC chained event payload"));
                }
            }
            if second & 0x70 != 0 {
                return Err(Error::Unsupported("unknown OSTC second event bits"));
            }
        }
        let alarm = first & 15;
        if alarm != 0 {
            dive.events.push(Event::new(
                when,
                if alarm == 6 {
                    EventKind::Bookmark { heading: None }
                } else {
                    EventKind::Vendor {
                        code: u32::from(alarm),
                        value: 0,
                    }
                },
            ));
        }
        if first & 0x10 != 0 {
            let oxygen = bytes.byte()?;
            let helium = bytes.byte()?;
            self.switch_manual(dive, oxygen, helium, when)?;
        }
        if first & 0x20 != 0 {
            let number = bytes.byte()?;
            let index = self
                .map_gas(number, dive)?
                .ok_or_else(|| invalid("switch to disabled gas"))?;
            self.active_gas = Some(index);
            dive.events
                .push(Event::new(when, EventKind::GasSwitch { gas_mix: index }));
        }
        if self.header.modern() {
            if first & 0x40 != 0 {
                self.setpoint = Some(Pressure::from_bar(f64::from(bytes.byte()?) / 100.0));
            }
            if second & 1 != 0 {
                let oxygen = bytes.byte()?;
                let helium = bytes.byte()?;
                self.switch_manual(dive, oxygen, helium, when)?;
            }
            self.position_events(second, bytes, dive, when)?;
        }
        Ok(first)
    }
    fn position_events(
        &self,
        second: u8,
        bytes: &mut SampleBytes<'_>,
        dive: &mut Dive,
        when: Duration,
    ) -> Result<()> {
        if second & 2 != 0 {
            let heading = bytes.word()?;
            dive.events.push(Event::new(
                when,
                EventKind::Bookmark {
                    heading: if heading & 0x8000 != 0 {
                        None
                    } else {
                        Some(u32::from(heading & 0x1ff))
                    },
                },
            ));
        }
        if second & 4 != 0 {
            let r = Reader::new(bytes.take(8)?);
            let longitude = f64::from(f32::from_le_bytes(r.field(0)?));
            let latitude = f64::from(f32::from_le_bytes(r.field(4)?));
            if !latitude.is_finite()
                || !longitude.is_finite()
                || latitude.abs() > 90.0
                || longitude.abs() > 180.0
            {
                return Err(invalid("GNSS coordinate"));
            }
            let placeholder =
                (latitude - 8.99).abs() < 0.00001 && (longitude - 47.77).abs() < 0.00001;
            if !(self.options.suppress_gnss_placeholder && placeholder) {
                dive.location = Some(Location::new(latitude, longitude));
            }
        }
        if second & 8 != 0 {
            let raw = bytes.word()?;
            dive.events.push(Event::new(
                when,
                EventKind::Vendor {
                    code: 0x1008,
                    value: u32::from(raw),
                },
            ));
        }
        Ok(())
    }
    fn switch_manual(
        &mut self,
        dive: &mut Dive,
        oxygen: u8,
        helium: u8,
        when: Duration,
    ) -> Result<()> {
        let index = add_gas(dive, oxygen, helium, GasUsage::OpenCircuit)?;
        self.active_gas = Some(index);
        dive.events
            .push(Event::new(when, EventKind::GasSwitch { gas_mix: index }));
        Ok(())
    }
    fn extended(
        &mut self,
        bytes: &mut SampleBytes<'_>,
        sample: &mut Sample,
        dive: &mut Dive,
    ) -> Result<()> {
        for field in &self.fields {
            if field.divisor == 0
                || self.sample_number % field.divisor != 0
                || (field.kind == 3 && self.disable_ppo2)
            {
                continue;
            }
            if field.kind == 3
                && bytes.remaining() < field.size
                && self.options.tolerate_missing_ppo2
                && self.affected_ppo2_firmware()?
            {
                self.disable_ppo2 = true;
                continue;
            }
            let raw = bytes.take(field.size)?;
            let r = Reader::new(raw);
            match field.kind {
                0 => {
                    sample.temperature = Some(Temperature::from_celsius(
                        f64::from(i16::from_le_bytes(r.field(0)?)) / 10.0,
                    ));
                }
                1 => {
                    if !(self.header.family == LogFamily::Ostc4Or5
                        && self.header.r.u16_le(48)? < 0x0810)
                    {
                        sample.deco = Some(if r.u8(0)? == 0 {
                            Deco::Ndl {
                                time: Duration::from_secs(u64::from(r.u8(1)?) * 60),
                            }
                        } else {
                            Deco::Stop {
                                depth: Depth::from_metres(f64::from(r.u8(0)?)),
                                time: Some(Duration::from_secs(u64::from(r.u8(1)?) * 60)),
                            }
                        });
                    }
                }
                2 => sample.gradient_factor = Some(r.u8(0)?),
                3 => {
                    for sensor in 0..3 {
                        let value = r.u8(sensor * if field.size == 9 { 3 } else { 1 })?;
                        sample
                            .ppo2_sensors
                            .push(Some(Pressure::from_bar(f64::from(value) / 100.0)));
                    }
                }
                5 => {
                    sample.cns = Some(if field.size == 1 {
                        f64::from(r.u8(0)?)
                    } else {
                        f64::from(r.u16_le(0)?)
                    });
                }
                6 => self.pressure(r, sample, dive)?,
                _ => {}
            }
        }
        Ok(())
    }
    fn pressure(&self, r: Reader<'_>, sample: &mut Sample, dive: &mut Dive) -> Result<()> {
        let value = r.u16_le(0)?;
        if value != 0 {
            let unit = if self.header.family == LogFamily::HwOs
                && (0x0a28..=0x0a32).contains(&self.header.firmware()?)
            {
                PressureUnit::Decibar
            } else {
                self.options.tank_pressure_unit.ok_or(Error::Unsupported(
                    "OSTC tank pressure requires unit policy",
                ))?
            };
            let pressure = Pressure::from_bar(
                f64::from(value)
                    / if unit == PressureUnit::Decibar {
                        10.0
                    } else {
                        1.0
                    },
            );
            let gas = self
                .active_gas
                .ok_or_else(|| invalid("tank pressure without active gas"))?;
            let index =
                if let Some(i) = dive.tanks.iter().position(|tank| tank.gas_mix == Some(gas)) {
                    i
                } else {
                    let mut tank = Tank::default();
                    tank.gas_mix = Some(gas);
                    tank.begin_pressure = Some(pressure);
                    dive.tanks.push(tank);
                    dive.tanks.len() - 1
                };
            if let Some(tank) = dive.tanks.get_mut(index) {
                tank.end_pressure = Some(pressure);
            }
            sample.pressures.push(TankPressure::new(index, pressure));
        }
        Ok(())
    }
    fn affected_ppo2_firmware(&self) -> Result<bool> {
        let firmware = self.header.firmware()?;
        Ok(self.header.family == LogFamily::HwOs
            && ((0x0303..=0x0308).contains(&firmware) || (0x0a39..=0x0a3f).contains(&firmware)))
    }
}
fn add_gas(dive: &mut Dive, oxygen: u8, helium: u8, usage: GasUsage) -> Result<usize> {
    if oxygen == 0 || u16::from(oxygen) + u16::from(helium) > 100 {
        return Err(invalid("gas composition"));
    }
    let gas = GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(f64::from(helium)),
        Some(usage),
    );
    if let Some(i) = dive.gas_mixes.iter().position(|mix| *mix == gas) {
        return Ok(i);
    }
    if dive.gas_mixes.len() >= 256 {
        return Err(invalid("too many gas mixtures"));
    }
    dive.gas_mixes.push(gas);
    Ok(dive.gas_mixes.len() - 1)
}
