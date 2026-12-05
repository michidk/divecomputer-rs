//! Stored-file interpretation and lossless Black two-file backup envelopes.
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    dive::{Dive, RawDive},
};
use divecomputer_protocol::{divesoft_freedom as divesoft, xdeep_black as black};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Timing {
    TickSeconds,
    LegacyFiveSeconds,
}
impl Timing {
    fn protocol(self) -> black::Timing {
        match self {
            Self::TickSeconds => black::Timing::TickSeconds,
            Self::LegacyFiveSeconds => black::Timing::LegacyFiveSeconds,
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PointTail {
    Preserve,
    CeilingSetpoint,
}
impl PointTail {
    pub(crate) fn protocol(self) -> divesoft::PointTail {
        match self {
            Self::Preserve => divesoft::PointTail::Preserve,
            Self::CeilingSetpoint => divesoft::PointTail::CeilingSetpoint,
        }
    }
}
pub(crate) fn black_record(record: &black::Record) -> Result<RawDive> {
    let length = u32::try_from(record.summary().len())
        .map_err(|_| Error::Unsupported("Black summary size"))?;
    let mut bytes = length.to_le_bytes().to_vec();
    bytes.extend_from_slice(record.summary());
    bytes.extend_from_slice(record.profile());
    Ok(RawDive::new(record.fingerprint()?.to_vec(), bytes))
}
pub(crate) fn parse_black(data: &[u8], timing: Timing) -> Result<Dive> {
    let reader = Reader::new(data);
    let length =
        usize::try_from(reader.u32_le(0)?).map_err(|_| Error::Unsupported("Black summary size"))?;
    let profile = length
        .checked_add(4)
        .and_then(|offset| data.get(offset..))
        .ok_or(Error::Unsupported("Black backup summary range"))?;
    black::parse(reader.slice(4, length)?, profile, timing.protocol())
}

/// Distinguishes opaque BLE fingerprints and identity from mounted-file timestamps.
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum DivesoftRoute {
    #[default]
    Files,
    Ble {
        version: [u8; 26],
    },
}

pub(crate) fn divesoft_version(version: &[u8; 26]) -> Result<(u16, String, String)> {
    let reader = Reader::new(version);
    let model = reader.u8(0)?;
    if !matches!(model, 10 | 19) {
        return Err(Error::Unsupported("Divesoft BLE model"));
    }
    let serial = reader.slice(10, 16)?;
    if !serial.is_ascii()
        || !serial
            .get(5..)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_digit))
    {
        return Err(Error::Unsupported(
            "Divesoft version serial ASCII or decimal suffix",
        ));
    }
    let serial = core::str::from_utf8(serial)
        .map_err(|_| Error::Unsupported("Divesoft serial ASCII"))?
        .to_owned();
    let firmware = format!(
        "{}.{}.{} build {}",
        reader.u8(3)?,
        reader.u8(4)?,
        reader.u8(5)?,
        reader.u32_le(6)?
    );
    Ok((u16::from(model), serial, firmware))
}

pub(crate) fn parse_divesoft(
    data: &[u8],
    tail: PointTail,
    route: DivesoftRoute,
    model: Option<u16>,
) -> Result<Dive> {
    let mut dive = divesoft::parse(data, tail.protocol())?;
    if let DivesoftRoute::Ble { version } = route {
        let (identified, serial, firmware) = divesoft_version(&version)?;
        if model.is_some_and(|code| code != identified) {
            return Err(Error::Unsupported(
                "Divesoft backup model conflicts with version",
            ));
        }
        // DLF stores a separate 12-character serial. Preserve it when present:
        // its relationship to the 16-character VERSION serial is not established.
        dive.device.serial.get_or_insert(serial);
        dive.device.firmware.get_or_insert(firmware);
    }
    Ok(dive)
}
