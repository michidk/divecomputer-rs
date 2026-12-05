//! Host/device clock correlation for direct Aladin and Memomouse records.
use divecomputer_core::{Error, Result, dive::Dive};
use divecomputer_protocol::uwatec_aladin_memomouse::{ClockCorrelation, parse};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Route {
    Direct,
    Memomouse,
}

pub(crate) fn parse_saved(data: &[u8], ticks: Option<u32>, host: Option<i64>) -> Result<Dive> {
    let ticks = ticks.ok_or(Error::Unsupported("Aladin backup requires device clock"))?;
    let host = host.ok_or(Error::Unsupported("Aladin backup requires host clock"))?;
    let timestamp = jiff::Timestamp::from_millisecond(host)
        .map_err(|_| Error::Unsupported("Aladin host clock range"))?;
    let mut dive = parse(
        data,
        ClockCorrelation::new(jiff::tz::Offset::UTC.to_datetime(timestamp), ticks),
    )?;
    dive.utc_offset = Some(0);
    Ok(dive)
}
