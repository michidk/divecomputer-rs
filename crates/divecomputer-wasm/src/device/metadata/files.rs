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
