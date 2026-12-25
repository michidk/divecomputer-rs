//! Explicit startup choice for the disputed Uwatec cradle handshake.
use divecomputer::protocol::uwatec_smart::Handshake;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum SerialHandshake {
    Required,
    Skip,
}
impl SerialHandshake {
    pub(crate) const fn protocol(self) -> Handshake {
        match self {
            Self::Required => Handshake::Required,
            Self::Skip => Handshake::Skip,
        }
    }
}

pub(crate) fn parse(
    metadata: &super::RawMetadata,
    device_ticks: u32,
    host_unix_millis: i64,
    data: &[u8],
) -> divecomputer::Result<divecomputer::dive::Dive> {
    let code = metadata
        .model_code
        .and_then(|code| u8::try_from(code).ok())
        .ok_or(divecomputer::Error::Unsupported(
            "Uwatec backups require an 8-bit modelCode",
        ))?;
    let mut options = divecomputer::protocol::uwatec_smart::ParseOptions::default();
    options.legacy_time = divecomputer::protocol::uwatec_smart::LegacyTime::Correlated(
        divecomputer::protocol::uwatec_smart::ClockCorrelation {
            device_ticks,
            host_unix_millis,
            utc_offset_seconds: 0,
        },
    );
    Ok(divecomputer::protocol::uwatec_smart::parse(
        data,
        divecomputer::protocol::uwatec_smart::Model::from_code(code)?,
        options,
    )?
    .dive)
}
