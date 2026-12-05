//! Bounds-checked SBEM descriptor interpretation; no I/O or firmware-specific layouts.

use super::packet::{dword, invalid, length, word};
use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    dive::{Deco, Dive, DiveMode, Event, EventKind, GasMix, GasUsage, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};

/// Parses a downloaded record: local timestamp (`u32le`), `SBEM`, four zero bytes,
/// then descriptor and data records. All descriptor IDs and lengths are checked.
///
/// Groups resolve their members through the current descriptors. Enum numbers are
/// resolved through each file's format text. Unknown fields with valid formats are
/// skipped. `TimeToSurface`, `GasTime`, Heading and tank volume/rating are not converted
/// because their physical units remain unresolved in the specification.
///
/// Vendor events use `(descriptor_id << 16) | enum_value` as their code and the
/// active flag as their value; raw bytes retain names and unsupported fields.
///
/// # Errors
/// Rejects invalid headers, descriptors, lengths, scalar encodings, recursive groups,
/// missing group members, invalid gas references and non-finite numeric values.
/// Format types whose sizes cannot be determined return `Unsupported`.
pub fn parse(data: &[u8]) -> Result<Dive> {
    let timestamp = dword(data, 0)?;
    if data.get(4..12) != Some(b"SBEM\0\0\0\0") {
        return Err(invalid("missing timestamp/SBEM header"));
    }
    let mut input = Input {
        bytes: data.get(12..).ok_or_else(|| invalid("SBEM header"))?,
        offset: 12,
    };
    let mut descriptors = BTreeMap::new();
    let mut state = State::new(timestamp)?;
    while !input.bytes.is_empty() {
        let marker = input.byte()?;
        if marker == 0 {
            let size = input.size()?;
            let mut entry = Input {
                bytes: input.take(size)?,
                offset: input.offset.saturating_sub(size),
            };
            let id = entry.u16()?;
            let body_size = entry
                .bytes
                .len()
                .checked_sub(1)
                .ok_or_else(|| invalid("descriptor lacks terminator"))?;
            let text = core::str::from_utf8(entry.take(body_size)?)
                .map_err(|_| invalid("descriptor text is not UTF-8"))?;
            if entry.byte()? != 0 || text.contains('\0') {
                return Err(invalid("descriptor terminator"));
            }
            let descriptor = Descriptor::read(text)?;
            if id == 0 {
                return Err(invalid("descriptor ID zero is reserved"));
            }
            if !descriptors.contains_key(&id) && descriptors.len() >= 4096 {
                return Err(invalid("too many descriptors"));
            }
            descriptors.insert(id, descriptor);
        } else {
            let id = if marker == 0xff {
                input.u16()?
            } else {
                u16::from(marker)
            };
            let size = input.size()?;
            let bytes = input.take(size)?;
            apply_record(
                id,
                bytes,
                &descriptors,
                &mut state,
                &mut Vec::new(),
                &mut BTreeMap::new(),
                &mut 1_000_000usize,
            )?;
        }
    }
    state.finish()
}

struct Input<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl<'a> Input<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let bytes = self.bytes.get(..size).ok_or_else(|| {
            Error::Protocol(format!(
                "Suunto EON SBEM: truncated field at {} (need {size} bytes)",
                self.offset
            ))
        })?;
        self.bytes = self
            .bytes
            .get(size..)
            .ok_or_else(|| invalid("SBEM length"))?;
        self.offset = self
            .offset
            .checked_add(size)
            .ok_or_else(|| invalid("SBEM offset overflow"))?;
        Ok(bytes)
    }
    fn byte(&mut self) -> Result<u8> {
        self.take(1)?
            .first()
            .copied()
            .ok_or_else(|| invalid("SBEM byte missing"))
    }
    fn u16(&mut self) -> Result<u16> {
        word(self.take(2)?, 0)
    }
    fn size(&mut self) -> Result<usize> {
        let n = self.byte()?;
        if n == 0xff {
            length(dword(self.take(4)?, 0)?)
        } else {
            Ok(usize::from(n))
        }
    }
}

struct Descriptor<'a> {
    path: Option<&'a str>,
    group: Vec<u16>,
    format: Option<&'a str>,
}
impl<'a> Descriptor<'a> {
    fn read(text: &'a str) -> Result<Self> {
        let mut descriptor = Self {
            path: None,
            group: Vec::new(),
            format: None,
        };
        for line in text.lines() {
            if let Some(path) = line.strip_prefix("<PTH>") {
                if descriptor.path.replace(path).is_some() {
                    return Err(invalid("duplicate PTH tag"));
                }
            } else if let Some(group) = line.strip_prefix("<GRP>") {
                if !descriptor.group.is_empty() {
                    return Err(invalid("duplicate GRP tag"));
                }
                for id in group.split(',') {
                    if descriptor.group.len() >= 256 {
                        return Err(invalid("group has too many members"));
                    }
                    descriptor
                        .group
                        .push(id.parse().map_err(|_| invalid("invalid group member ID"))?);
                }
            } else if let Some(format) = line.strip_prefix("<FRM>") {
                if descriptor.format.replace(format).is_some() {
                    return Err(invalid("duplicate FRM tag"));
                }
            } else if !line.starts_with("<MOD>") {
                return Err(invalid("unknown descriptor tag"));
            }
        }
        if descriptor.group.is_empty() && (descriptor.path.is_none() || descriptor.format.is_none())
        {
            return Err(invalid("descriptor needs PTH/FRM or GRP"));
        }
        Ok(descriptor)
    }
    fn size(&self) -> Result<Option<usize>> {
        let format = self
            .format
            .ok_or_else(|| invalid("group cannot be a scalar"))?;
        let kind = format
            .split(',')
            .next()
            .ok_or_else(|| invalid("empty format"))?;
        if kind == "utf8" {
            return Ok(None);
        }
        if kind == "bool" || kind.starts_with("enum:") {
            return Ok(Some(1));
        }
        let digits = kind
            .find(|c: char| c.is_ascii_digit())
            .ok_or(Error::Unsupported("unknown SBEM format size"))?;
        if !matches!(kind.get(..digits), Some("uint" | "duint" | "int" | "float")) {
            return Err(Error::Unsupported("SBEM scalar encoding"));
        }
        let bits: usize = kind
            .get(digits..)
            .ok_or_else(|| invalid("format size"))?
            .parse()
            .map_err(|_| invalid("invalid format bit width"))?;
        if !matches!(bits, 8 | 16 | 32 | 64) {
            return Err(Error::Unsupported("SBEM scalar bit width"));
        }
        Ok(Some(bits / 8))
    }
    fn validate_value(&self, bytes: &[u8]) -> Result<()> {
        let format = self.format.ok_or_else(|| invalid("scalar lacks format"))?;
        let kind = format
            .split(',')
            .next()
            .ok_or_else(|| invalid("empty format"))?;
        if kind == "utf8" {
            text(bytes)?;
        } else if kind == "bool" {
            if byte(bytes)? > 1 {
                return Err(invalid("boolean value exceeds one"));
            }
        } else if kind.starts_with("enum:") {
            self.enum_name(byte(bytes)?)?;
        } else if kind == "float32" {
            float(bytes)?;
        } else if kind == "float64" {
            let bits = bytes
                .first_chunk::<8>()
                .ok_or_else(|| invalid("float64 width"))?;
            if !f64::from_le_bytes(*bits).is_finite() {
                return Err(invalid("non-finite float64"));
            }
        } else if !kind.starts_with("uint")
            && !kind.starts_with("duint")
            && !kind.starts_with("int")
        {
            return Err(Error::Unsupported("SBEM scalar encoding"));
        }
        Ok(())
    }
    fn enum_name(&self, value: u8) -> Result<&str> {
        let entries = self
            .format
            .and_then(|f| f.strip_prefix("enum:"))
            .ok_or_else(|| invalid("event/gas field lacks enum format"))?;
        for entry in entries.split(',') {
            let (number, name) = entry
                .split_once('=')
                .ok_or_else(|| invalid("invalid enum entry"))?;
            if number
                .parse::<u8>()
                .map_err(|_| invalid("invalid enum number"))?
                == value
            {
                return Ok(name);
            }
        }
        Err(invalid("enum value absent from descriptor"))
    }
    fn nil(&self, bytes: &[u8]) -> Result<bool> {
        let Some(format) = self.format else {
            return Ok(false);
        };
        let Some(value) = format
            .split(',')
            .find_map(|part| part.strip_prefix("nillable="))
        else {
            return Ok(false);
        };
        let sentinel: i128 = value
            .parse()
            .map_err(|_| invalid("invalid nillable sentinel"))?;
        Ok(integer(bytes, format.starts_with("int"))? == sentinel)
    }
}

fn spend_work(budget: &mut usize) -> Result<()> {
    *budget = budget
        .checked_sub(1)
        .ok_or_else(|| invalid("descriptor expansion exceeds work limit"))?;
    Ok(())
}

fn record_size(
    id: u16,
    descriptors: &BTreeMap<u16, Descriptor<'_>>,
    stack: &mut Vec<u16>,
    sizes: &mut BTreeMap<u16, usize>,
    maximum: usize,
    budget: &mut usize,
) -> Result<usize> {
    spend_work(budget)?;
    if let Some(&size) = sizes.get(&id) {
        return if size <= maximum {
            Ok(size)
        } else {
            Err(invalid("group exceeds record payload"))
        };
    }
    let descriptor = descriptors
        .get(&id)
        .ok_or_else(|| invalid("group references undefined descriptor"))?;
    if descriptor.group.is_empty() {
        return descriptor
            .size()?
            .ok_or_else(|| invalid("variable-width field inside group"));
    }
    if stack.len() >= 32 || stack.contains(&id) {
        return Err(invalid("recursive or excessively nested group"));
    }
    stack.push(id);
    let mut size = 0usize;
    for member in &descriptor.group {
        size = size
            .checked_add(record_size(
                *member,
                descriptors,
                stack,
                sizes,
                maximum,
                budget,
            )?)
            .ok_or_else(|| invalid("group size overflow"))?;
        if size > maximum {
            return Err(invalid("group exceeds record payload"));
        }
    }
    stack.pop();
    sizes.insert(id, size);
    Ok(size)
}

fn apply_record(
    id: u16,
    bytes: &[u8],
    descriptors: &BTreeMap<u16, Descriptor<'_>>,
    state: &mut State,
    stack: &mut Vec<u16>,
    sizes: &mut BTreeMap<u16, usize>,
    budget: &mut usize,
) -> Result<()> {
    spend_work(budget)?;
    let descriptor = descriptors
        .get(&id)
        .ok_or_else(|| invalid("record references undefined descriptor"))?;
    if descriptor.group.is_empty() {
        if descriptor.size()?.is_some_and(|size| size != bytes.len()) {
            return Err(invalid("scalar record length differs from format"));
        }
        if descriptor.nil(bytes)? {
            return Ok(());
        }
        descriptor.validate_value(bytes)?;
        return state.field(id, descriptor, bytes);
    }
    if stack.len() >= 32 || stack.contains(&id) {
        return Err(invalid("recursive or excessively nested group"));
    }
    stack.push(id);
    let mut input = Input { bytes, offset: 0 };
    for member in &descriptor.group {
        let size = record_size(
            *member,
            descriptors,
            stack,
            sizes,
            input.bytes.len(),
            budget,
        )?;
        apply_record(
            *member,
            input.take(size)?,
            descriptors,
            state,
            stack,
            sizes,
            budget,
        )?;
    }
    stack.pop();
    if !input.bytes.is_empty() {
        return Err(invalid("trailing group data"));
    }
    Ok(())
}

fn integer(bytes: &[u8], signed: bool) -> Result<i128> {
    if !matches!(bytes.len(), 1 | 2 | 4 | 8) {
        return Err(invalid("invalid integer width"));
    }
    let mut value = 0i128;
    for (offset, byte) in bytes.iter().enumerate() {
        let shift =
            u32::try_from(offset.saturating_mul(8)).map_err(|_| invalid("integer shift"))?;
        value |= i128::from(*byte)
            .checked_shl(shift)
            .ok_or_else(|| invalid("integer shift overflow"))?;
    }
    if signed && bytes.last().is_some_and(|byte| byte & 0x80 != 0) {
        let bits =
            u32::try_from(bytes.len().saturating_mul(8)).map_err(|_| invalid("signed width"))?;
        value = value
            .checked_sub(
                1i128
                    .checked_shl(bits)
                    .ok_or_else(|| invalid("signed shift"))?,
            )
            .ok_or_else(|| invalid("signed integer overflow"))?;
    }
    Ok(value)
}
fn unsigned(bytes: &[u8]) -> Result<u64> {
    u64::try_from(integer(bytes, false)?).map_err(|_| invalid("unsigned integer overflow"))
}
fn byte(bytes: &[u8]) -> Result<u8> {
    u8::try_from(unsigned(bytes)?).map_err(|_| invalid("byte value overflow"))
}
fn signed16(bytes: &[u8]) -> Result<i16> {
    i16::try_from(integer(bytes, true)?).map_err(|_| invalid("signed sample overflow"))
}
fn float(bytes: &[u8]) -> Result<f64> {
    let value = f64::from(f32::from_bits(dword(bytes, 0)?));
    if bytes.len() != 4 || !value.is_finite() {
        return Err(invalid("invalid/non-finite float32"));
    }
    Ok(value)
}
fn text(bytes: &[u8]) -> Result<&str> {
    core::str::from_utf8(bytes)
        .map(|s| s.trim_end_matches('\0'))
        .map_err(|_| invalid("invalid UTF-8 value"))
}
fn nonnegative_depth(value: f64) -> Result<Depth> {
    if value < 0.0 {
        return Err(invalid("negative depth"));
    }
    Ok(Depth::from_metres(value))
}

#[derive(Default)]
struct Gas {
    oxygen: Option<u8>,
    helium: Option<u8>,
    usage: Option<GasUsage>,
    transmitter: Option<String>,
}
struct State {
    dive: Dive,
    gases: Vec<Gas>,
    elapsed: Duration,
    pause: Duration,
    ceiling: Option<Depth>,
    cylinder: Option<usize>,
    event: Option<(String, String, u32)>,
    low_setpoint: Option<Pressure>,
    high_setpoint: Option<Pressure>,
    custom_setpoint: Option<Pressure>,
}
impl State {
    fn new(timestamp: u32) -> Result<Self> {
        let mut dive = Dive::default();
        dive.start = Some(
            jiff::tz::Offset::UTC.to_datetime(
                jiff::Timestamp::from_second(i64::from(timestamp))
                    .map_err(|_| invalid("timestamp out of range"))?,
            ),
        );
        dive.device.brand = Some("Suunto".into());
        Ok(Self {
            dive,
            gases: Vec::new(),
            elapsed: Duration::ZERO,
            pause: Duration::ZERO,
            ceiling: None,
            cylinder: None,
            event: None,
            low_setpoint: None,
            high_setpoint: None,
            custom_setpoint: None,
        })
    }
    fn sample(&mut self) -> Result<&mut Sample> {
        self.dive
            .samples
            .last_mut()
            .ok_or_else(|| invalid("sample field before sample time"))
    }
    fn gas(&mut self) -> Result<&mut Gas> {
        self.gases
            .last_mut()
            .ok_or_else(|| invalid("gas field before gas state"))
    }
    fn finish_sample(&mut self) {
        if let Some(sample) = self.dive.samples.last_mut() {
            if sample.deco.is_none() {
                if let Some(depth) = self.ceiling.filter(|d| d.metres() > 0.0) {
                    sample.deco = Some(Deco::Stop {
                        depth,
                        time: Duration::ZERO,
                    });
                }
            }
        }
    }
    fn field(&mut self, id: u16, descriptor: &Descriptor<'_>, bytes: &[u8]) -> Result<()> {
        let path = descriptor
            .path
            .ok_or_else(|| invalid("scalar lacks path"))?;
        let Some(path) = path.strip_prefix("sml.DeviceLog.") else {
            return Ok(());
        };
        if let Some(path) = path.strip_prefix("Header.") {
            return self.header(path, descriptor, bytes);
        }
        if let Some(path) = path.strip_prefix("Device.") {
            match path {
                "SerialNumber" => self.dive.device.serial = Some(text(bytes)?.into()),
                "Name" => self.dive.device.model = Some(text(bytes)?.into()),
                "Info.SW" => self.dive.device.firmware = Some(text(bytes)?.into()),
                _ => {}
            }
            return Ok(());
        }
        if let Some(path) = path.strip_prefix("Samples") {
            return self.sample_field(id, path, descriptor, bytes);
        }
        Ok(())
    }
    fn header(&mut self, path: &str, descriptor: &Descriptor<'_>, bytes: &[u8]) -> Result<()> {
        match path {
            "Duration" => self.dive.duration = Some(Duration::from_secs(unsigned(bytes)?)),
            "PauseDuration" => self.pause = Duration::from_secs(unsigned(bytes)?),
            "Depth.Max" => {
                let depth = nonnegative_depth(float(bytes)?)?;
                if self.dive.max_depth.is_none_or(|old| old < depth) {
                    self.dive.max_depth = Some(depth);
                }
            }
            "Depth.Avg" => self.dive.avg_depth = Some(nonnegative_depth(float(bytes)?)?),
            "Diving.SurfacePressure" => {
                self.dive.surface_pressure = Some(Pressure::from_bar(
                    f64::from(
                        u32::try_from(unsigned(bytes)?).map_err(|_| invalid("surface pressure"))?,
                    ) / 100_000.0,
                ));
            }
            "Diving.DiveMode" => {
                self.dive.mode = match text(bytes)? {
                    "Air" | "Nitrox" | "Trimix" => Some(DiveMode::OpenCircuit),
                    "CCR" => Some(DiveMode::ClosedCircuit),
                    "Gauge" => Some(DiveMode::Gauge),
                    "Freedive" => Some(DiveMode::Freedive),
                    _ => None,
                }
            }
            "Diving.LowSetPoint" => self.low_setpoint = Some(pressure_pa(bytes)?),
            "Diving.HighSetPoint" => self.high_setpoint = Some(pressure_pa(bytes)?),
            "Diving.Gases+Gas.State" => {
                if self.gases.len() >= 256 {
                    return Err(invalid("too many gases"));
                }
                let name = descriptor.enum_name(byte(bytes)?)?;
                let usage = if name.eq_ignore_ascii_case("Diluent") {
                    Some(GasUsage::Diluent)
                } else if name.eq_ignore_ascii_case("Oxygen") {
                    Some(GasUsage::Oxygen)
                } else if name.eq_ignore_ascii_case("Primary") {
                    Some(GasUsage::OpenCircuit)
                } else {
                    None
                };
                self.gases.push(Gas {
                    usage,
                    ..Gas::default()
                });
            }
            "Diving.Gases.Gas.Oxygen" => self.gas()?.oxygen = Some(byte(bytes)?),
            "Diving.Gases.Gas.Helium" => self.gas()?.helium = Some(byte(bytes)?),
            "Diving.Gases.Gas.TransmitterID" => self.gas()?.transmitter = Some(text(bytes)?.into()),
            _ => {}
        }
        Ok(())
    }
    fn sample_field(
        &mut self,
        id: u16,
        path: &str,
        descriptor: &Descriptor<'_>,
        bytes: &[u8],
    ) -> Result<()> {
        if path == "+Sample.Time" {
            self.finish_sample();
            self.elapsed = self
                .elapsed
                .checked_add(Duration::from_millis(unsigned(bytes)?))
                .ok_or_else(|| invalid("sample time overflow"))?;
            let mut sample = Sample::default();
            sample.time = self.elapsed;
            self.dive.samples.push(sample);
            self.ceiling = None;
            self.cylinder = None;
            self.event = None;
            return Ok(());
        }
        let Some(path) = path.strip_prefix(".Sample.") else {
            return Ok(());
        };
        match path {
            "Depth" => {
                let raw = u16::try_from(unsigned(bytes)?).map_err(|_| invalid("depth width"))?;
                if raw != u16::MAX {
                    let depth = Depth::from_metres(f64::from(raw) / 100.0);
                    self.sample()?.depth = Some(depth);
                    if self.dive.max_depth.is_none_or(|old| old < depth) {
                        self.dive.max_depth = Some(depth);
                    }
                }
            }
            "Temperature" => {
                let raw = signed16(bytes)?;
                if raw > -3000 {
                    self.sample()?.temperature =
                        Some(Temperature::from_celsius(f64::from(raw) / 10.0));
                }
            }
            "NoDecTime" => {
                let raw = signed16(bytes)?;
                if raw >= 0 {
                    self.sample()?.deco = Some(Deco::Ndl {
                        time: Duration::from_secs(
                            u64::try_from(raw)
                                .map_err(|_| invalid("NDL sign"))?
                                .saturating_mul(60),
                        ),
                    });
                }
            }
            "Ceiling" => {
                let raw = u16::try_from(unsigned(bytes)?).map_err(|_| invalid("ceiling width"))?;
                if raw != u16::MAX {
                    self.ceiling = Some(Depth::from_metres(f64::from(raw) / 100.0));
                }
            }
            "Cylinders+Cylinder.GasNumber" => {
                self.cylinder = Some(self.gas_index(unsigned(bytes)?)?);
            }
            "Cylinders.Cylinder.Pressure" => {
                let raw =
                    u16::try_from(unsigned(bytes)?).map_err(|_| invalid("tank pressure width"))?;
                if raw != u16::MAX {
                    let tank = self
                        .cylinder
                        .ok_or_else(|| invalid("pressure before cylinder number"))?;
                    self.sample()?.pressures.push(TankPressure::new(
                        tank,
                        Pressure::from_bar(f64::from(raw) / 100.0),
                    ));
                }
            }
            _ => return self.event_field(id, path, descriptor, bytes),
        }
        Ok(())
    }

    fn event_field(
        &mut self,
        id: u16,
        path: &str,
        descriptor: &Descriptor<'_>,
        bytes: &[u8],
    ) -> Result<()> {
        match path {
            "Events.GasSwitch.GasNumber" | "Events+GasSwitch.GasNumber" => {
                let gas_mix = self.gas_index(unsigned(bytes)?)?;
                self.dive
                    .events
                    .push(Event::new(self.elapsed, EventKind::GasSwitch { gas_mix }));
            }
            "Events+GasEdit.InsertGasNumber"
            | "Events.GasEdit.InsertGasNumber"
            | "Events+GasEdit.RemoveGasNumber"
            | "Events.GasEdit.RemoveGasNumber" => {
                let gas = u16::try_from(unsigned(bytes)?)
                    .map_err(|_| invalid("gas-edit number width"))?;
                self.dive.events.push(Event::new(
                    self.elapsed,
                    EventKind::Vendor {
                        code: u32::from(id) << 16,
                        value: u32::from(gas),
                    },
                ));
            }
            "Events.Bookmark.Name" => self.dive.events.push(Event::new(
                self.elapsed,
                EventKind::Bookmark { heading: None },
            )),
            "Events.SetPoint.Type" => {
                let name = descriptor.enum_name(byte(bytes)?)?;
                let setpoint = if name.eq_ignore_ascii_case("Low") {
                    self.low_setpoint
                } else if name.eq_ignore_ascii_case("High") {
                    self.high_setpoint
                } else if name.eq_ignore_ascii_case("Custom") {
                    self.custom_setpoint
                } else {
                    return Ok(());
                };
                self.sample()?.setpoint = setpoint;
            }
            "Events.Events.SetPoint.PO2" => self.custom_setpoint = Some(pressure_pa(bytes)?),
            _ if path.ends_with(".Type")
                && (path.starts_with("Events+") || path.starts_with("Events.")) =>
            {
                let value = byte(bytes)?;
                self.event = Some((
                    path.trim_end_matches(".Type").replace('+', "."),
                    descriptor.enum_name(value)?.to_string(),
                    (u32::from(id) << 16) | u32::from(value),
                ));
            }
            _ if path.ends_with(".Active")
                && (path.starts_with("Events.") || path.starts_with("Events+"))
                && !path.contains("DiveTimer") =>
            {
                let active = byte(bytes)?;
                if active > 1 {
                    return Err(invalid("event active is not boolean"));
                }
                let (category, name, code) = self
                    .event
                    .take()
                    .ok_or_else(|| invalid("event active without type"))?;
                if category != path.trim_end_matches(".Active").replace('+', ".") {
                    return Err(invalid("event active category differs from type"));
                }
                if name.eq_ignore_ascii_case("Closed Circuit Mode")
                    && active == 1
                    && self.dive.mode.is_none()
                {
                    self.dive.mode = Some(DiveMode::ClosedCircuit);
                }
                self.dive.events.push(Event::new(
                    self.elapsed,
                    EventKind::Vendor {
                        code,
                        value: u32::from(active),
                    },
                ));
            }
            _ => {}
        }
        Ok(())
    }
    fn gas_index(&self, number: u64) -> Result<usize> {
        let index = number
            .checked_sub(1)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| invalid("gas number must be one-based"))?;
        if index >= self.gases.len() {
            return Err(invalid("gas number exceeds gas list"));
        }
        Ok(index)
    }
    fn finish(mut self) -> Result<Dive> {
        self.finish_sample();
        if let Some(duration) = self.dive.duration {
            self.dive.duration = Some(
                duration
                    .checked_sub(self.pause)
                    .ok_or_else(|| invalid("pause duration exceeds duration"))?,
            );
        } else if !self.dive.samples.is_empty() {
            self.dive.duration = Some(self.elapsed);
        }
        for (index, gas) in self.gases.into_iter().enumerate() {
            let oxygen = gas.oxygen.ok_or_else(|| invalid("gas oxygen missing"))?;
            let helium = gas.helium.ok_or_else(|| invalid("gas helium missing"))?;
            if u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
                return Err(invalid("gas fractions exceed 100 percent"));
            }
            self.dive.gas_mixes.push(GasMix::new(
                GasFraction::from_percent(f64::from(oxygen)),
                GasFraction::from_percent(f64::from(helium)),
                gas.usage,
            ));
            let mut tank = Tank::default();
            tank.gas_mix = Some(index);
            tank.usage = gas.usage;
            tank.transmitter = gas.transmitter;
            for sample in &self.dive.samples {
                for reading in sample
                    .pressures
                    .iter()
                    .filter(|reading| reading.tank == index)
                {
                    tank.begin_pressure.get_or_insert(reading.pressure);
                    tank.end_pressure = Some(reading.pressure);
                }
            }
            self.dive.tanks.push(tank);
        }
        Ok(self.dive)
    }
}
fn pressure_pa(bytes: &[u8]) -> Result<Pressure> {
    let value = u32::try_from(unsigned(bytes)?).map_err(|_| invalid("partial pressure width"))?;
    Ok(Pressure::from_bar(f64::from(value) / 100_000.0))
}
