use crate::mares_iconhd::wire::{byte, date, dword, field, invalid, word};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    checksum::CRC_16_XMODEM,
    dive::{Deco, Dive, DiveMode, Event, EventKind, GasMix, Salinity, Sample, Tank, TankPressure},
    units::{Depth, GasFraction, Pressure, Temperature},
};

/// Parses a header object and optional profile without I/O. All profile records require
/// matching tags and valid XMODEM CRCs. Missing profiles yield header-only dives.
/// Unknown alarms are vendor events. Ambiguous temperature masks and SCR TTS stay raw.
///
/// # Errors
/// Rejects malformed lengths, invalid fields and unsupported record versions.
pub fn parse(header: &[u8], profile: Option<&[u8]>) -> Result<Dive> {
    if word(header, 0)? != 1 {
        return Err(invalid("Genius header object type"));
    }
    let major = byte(header, 3)?;
    let minor = byte(header, 2)?;
    if major > 2 || (major == 2 && minor > 0) {
        return Err(Error::Unsupported("Genius header version"));
    }
    let extra = match byte(header, 16)? {
        0 => 0usize,
        1 => 8,
        _ => return Err(Error::Unsupported("Genius log format")),
    };
    let size = 184usize
        .saturating_add(extra)
        .saturating_add(if major >= 1 { 16 } else { 0 });
    if header.len() != size {
        return Err(invalid("Genius header exact length"));
    }
    let settings = dword(header, 12)?;
    let mut dive = Dive::default();
    dive.device.brand = Some("Mares".into());
    let packed = dword(header, 8)?;
    dive.start = Some(date(
        u16::try_from(packed >> 20).map_err(|_| invalid("year"))?,
        u16::try_from((packed >> 16) & 15).map_err(|_| invalid("month"))?,
        u16::try_from((packed >> 11) & 31).map_err(|_| invalid("day"))?,
        u16::try_from(packed & 31).map_err(|_| invalid("hour"))?,
        u16::try_from((packed >> 5) & 63).map_err(|_| invalid("minute"))?,
    )?);
    dive.mode = Some(match settings & 15 {
        0..=3 | 7 => DiveMode::OpenCircuit,
        4 => DiveMode::Gauge,
        5 => DiveMode::Freedive,
        6 => DiveMode::SemiClosed,
        _ => return Err(invalid("Genius mode")),
    });
    dive.salinity = match (settings >> 5) & 3 {
        0 => Some(Salinity::Fresh),
        1 => Some(Salinity::Salt),
        2 => Some(Salinity::En13319),
        _ => None,
    };
    dive.max_depth = Some(Depth::from_metres(
        f64::from(word(header, 34usize.saturating_add(extra))?) / 10.0,
    ));
    dive.avg_depth = Some(Depth::from_metres(
        f64::from(word(header, 36usize.saturating_add(extra))?) / 10.0,
    ));
    dive.max_temperature = Some(Temperature::from_celsius(
        f64::from(i16::from_le_bytes(field(
            header,
            38usize.saturating_add(extra),
        )?)) / 10.0,
    ));
    dive.min_temperature = Some(Temperature::from_celsius(
        f64::from(i16::from_le_bytes(field(
            header,
            40usize.saturating_add(extra),
        )?)) / 10.0,
    ));
    dive.surface_pressure = Some(Pressure::from_millibar(f64::from(word(
        header,
        62usize.saturating_add(extra),
    )?)));
    parse_gases(header, extra, &mut dive)?;
    let Some(profile) = profile else {
        return Ok(dive);
    };
    let count = usize::from(word(header, 32usize.saturating_add(extra))?);
    parse_profile(profile, settings, count, &mut dive)?;
    Ok(dive)
}
/// Splits the download representation (header followed by an optional profile) and parses it.
///
/// # Errors
/// Rejects truncated headers and invalid profile records.
pub fn parse_record(data: &[u8]) -> Result<Dive> {
    let extra = if byte(data, 16)? == 1 { 8usize } else { 0 };
    let size = 184usize
        .saturating_add(extra)
        .saturating_add(if byte(data, 3)? >= 1 { 16 } else { 0 });
    let header = data
        .get(..size)
        .ok_or_else(|| invalid("download header length"))?;
    let profile = data
        .get(size..)
        .ok_or_else(|| invalid("download profile offset"))?;
    parse(header, (!profile.is_empty()).then_some(profile))
}

fn parse_gases(header: &[u8], extra: usize, dive: &mut Dive) -> Result<()> {
    for gas in 0usize..5 {
        let offset = 84usize
            .saturating_add(extra)
            .saturating_add(gas.saturating_mul(20));
        let mix = dword(header, offset)?;
        if matches!((mix >> 21) & 3, 0) {
            break;
        }
        let oxygen = mix & 127;
        let nitrogen = (mix >> 7) & 127;
        let helium = (mix >> 14) & 127;
        if oxygen.saturating_add(nitrogen).saturating_add(helium) != 100 {
            return Err(invalid("Genius gas fractions do not sum to 100"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(oxygen)),
            GasFraction::from_percent(f64::from(helium)),
            None,
        ));
        let start = word(header, offset.saturating_add(4))?;
        let end = word(header, offset.saturating_add(6))?;
        if start != 0 || end != 0 && end != 36000 {
            if dive.tanks.len() != gas {
                return Err(invalid("Genius noncontiguous active tanks"));
            }
            let mut tank = Tank::default();
            tank.gas_mix = Some(gas);
            tank.begin_pressure =
                (start != 0).then_some(Pressure::from_bar(f64::from(start) / 100.0));
            tank.end_pressure =
                (end != 0 && end != 36000).then_some(Pressure::from_bar(f64::from(end) / 100.0));
            dive.tanks.push(tank);
        }
    }
    Ok(())
}

fn parse_profile(profile: &[u8], settings: u32, count: usize, dive: &mut Dive) -> Result<()> {
    let kind = word(profile, 0)?;
    let profile_major = byte(profile, 3)?;
    let profile_minor = byte(profile, 2)?;
    match kind {
        0 if profile_major < 2 || profile_major == 2 && profile_minor == 0 => {}
        1 if profile_major == 0 && profile_minor <= 2 => {}
        _ => return Err(Error::Unsupported("Genius profile type/version")),
    }
    let timeout = if kind == 0 && profile_major >= 1 {
        u64::from((settings >> 13) & 63).saturating_mul(60)
    } else {
        180
    };
    let mut cursor = 4usize;
    let mut active_gas = None;
    while cursor < profile.len() {
        let tag = field::<4>(profile, cursor)?;
        let length = match &tag {
            b"DSTR" => 58usize,
            b"TISS" => 138,
            b"DPRS" => 34,
            b"SDPT" => 78,
            b"AIRS" => 16,
            b"DEND" => 162,
            _ => return Err(invalid("unknown Genius profile record tag")),
        };
        let end = cursor
            .checked_add(length)
            .ok_or_else(|| invalid("record end overflow"))?;
        let record = profile
            .get(cursor..end)
            .ok_or_else(|| invalid("truncated Genius record"))?;
        if field::<4>(record, length.saturating_sub(4))? != tag {
            return Err(invalid("Genius record end tag"));
        }
        let crc_offset = length.saturating_sub(6);
        let body = record
            .get(4..crc_offset)
            .ok_or_else(|| invalid("record CRC range"))?;
        if CRC_16_XMODEM.checksum(body) != word(record, crc_offset)? {
            return Err(invalid("Genius record CRC mismatch"));
        }
        match &tag {
            b"DPRS" | b"SDPT" => {
                parse_sample(record, tag == *b"SDPT", &mut active_gas, dive)?;
            }
            b"AIRS" => {
                let gas = active_gas.ok_or_else(|| invalid("AIRS before sample"))?;
                if gas >= dive.tanks.len() {
                    return Err(invalid("AIRS tank index"));
                }
                dive.samples
                    .last_mut()
                    .ok_or_else(|| invalid("AIRS missing sample"))?
                    .pressures
                    .push(TankPressure::new(
                        gas,
                        Pressure::from_bar(f64::from(word(record, 4)?) / 100.0),
                    ));
            }
            _ => {}
        }
        cursor = end;
    }
    if dive.samples.len() != count {
        return Err(invalid("Genius profile count mismatch"));
    }
    dive.duration = u64::try_from(count)
        .map_err(|_| invalid("sample count"))?
        .saturating_mul(5)
        .checked_sub(timeout)
        .map(Duration::from_secs);
    Ok(())
}

fn parse_sample(
    record: &[u8],
    scr: bool,
    active_gas: &mut Option<usize>,
    dive: &mut Dive,
) -> Result<()> {
    let flags = dword(record, if scr { 28 } else { 24 })?;
    let gas = usize::try_from((flags >> 6) & 15).map_err(|_| invalid("gas index"))?;
    if !dive.gas_mixes.is_empty() && gas >= dive.gas_mixes.len() {
        return Err(invalid("Genius sample gas index"));
    }
    let mut sample = Sample::default();
    sample.time = Duration::from_secs(
        u64::try_from(dive.samples.len().saturating_add(1))
            .map_err(|_| invalid("sample count"))?
            .saturating_mul(5),
    );
    sample.depth = Some(Depth::from_metres(
        f64::from(word(record, if scr { 6 } else { 4 })?) / 10.0,
    ));
    sample.temperature = Some(Temperature::from_celsius(
        f64::from(word(record, if scr { 10 } else { 8 })?) / 10.0,
    ));
    let deco_bit = if scr { 1 << 10 } else { 1 << 18 };
    let stop = flags & deco_bit != 0;
    let (deco_depth, deco_minutes) = if scr {
        let value = dword(record, 32)?;
        if stop {
            ((value >> 3) & 127, (value >> 10) & 255)
        } else {
            (0, value & 255)
        }
    } else {
        ((flags >> 19) & 127, u32::from(word(record, 14)?))
    };
    sample.deco = Some(if stop {
        Deco::Stop {
            depth: Depth::from_metres(f64::from(deco_depth)),
            time: Some(Duration::from_secs(
                u64::from(deco_minutes).saturating_mul(60),
            )),
        }
    } else {
        Deco::Ndl {
            time: Duration::from_secs(u64::from(deco_minutes).saturating_mul(60)),
        }
    });
    if !dive.gas_mixes.is_empty() && *active_gas != Some(gas) {
        dive.events.push(Event::new(
            sample.time,
            EventKind::GasSwitch { gas_mix: gas },
        ));
    }
    *active_gas = Some(gas);
    let alarms = dword(record, if scr { 24 } else { 16 })?;
    if alarms != 0 {
        dive.events.push(Event::new(
            sample.time,
            EventKind::Vendor {
                code: alarms,
                value: 0,
            },
        ));
    }
    if flags & 0x3c != 0 {
        dive.events.push(Event::new(
            sample.time,
            EventKind::Bookmark { heading: None },
        ));
    }
    dive.samples.push(sample);
    Ok(())
}
