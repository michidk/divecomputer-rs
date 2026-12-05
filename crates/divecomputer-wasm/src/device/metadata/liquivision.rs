//! Explicit interpretations and detected firmware retained in Liquivision backups.
use divecomputer_core::{Error, Result, dive::Dive};
use divecomputer_protocol::liquivision_lynx::{self as protocol, Context, Model};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ExtendedSamples {
    Sixteen,
    Eighteen,
}
impl ExtendedSamples {
    pub(crate) fn protocol(self) -> protocol::ExtendedSamples {
        match self {
            Self::Sixteen => protocol::ExtendedSamples::Sixteen,
            Self::Eighteen => protocol::ExtendedSamples::Eighteen,
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum XenCrc {
    ExcludeTwo,
    WholeTail,
}
impl XenCrc {
    pub(crate) fn protocol(self) -> protocol::XenCrc {
        match self {
            Self::ExcludeTwo => protocol::XenCrc::ExcludeTwo,
            Self::WholeTail => protocol::XenCrc::WholeTail,
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Pacing {
    Burst,
    BytePaced,
}
impl Pacing {
    pub(crate) fn is_paced(self) -> bool {
        matches!(self, Self::BytePaced)
    }
}
pub(crate) fn parse_saved(
    data: &[u8],
    model: Option<u16>,
    key: Option<u32>,
    extended: ExtendedSamples,
    xen_crc: XenCrc,
) -> Result<Dive> {
    let model = Model::from_code(model.ok_or(Error::Unsupported(
        "Liquivision backup requires detected modelCode",
    ))?)?;
    let key = key.ok_or(Error::Unsupported(
        "Liquivision backup requires detected firmware key",
    ))?;
    protocol::parse(
        data,
        &Context::with_extended_policy(model, key, extended.protocol(), xen_crc.protocol())?,
    )
}
