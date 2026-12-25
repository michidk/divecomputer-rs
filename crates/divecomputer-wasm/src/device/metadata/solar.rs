//! Explicit choices for the provisional Solar Link index and marker formats.
use divecomputer::protocol::tusa_dc_solar_link;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Model {
    Iq1204,
    Z1,
}
impl Model {
    pub(crate) const fn protocol(self) -> tusa_dc_solar_link::Model {
        match self {
            Self::Iq1204 => tusa_dc_solar_link::Model::Iq1204,
            Self::Z1 => tusa_dc_solar_link::Model::Z1,
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Markers {
    Retain,
    Skip,
}
impl Markers {
    pub(crate) const fn protocol(self) -> tusa_dc_solar_link::Markers {
        match self {
            Self::Retain => tusa_dc_solar_link::Markers::Retain,
            Self::Skip => tusa_dc_solar_link::Markers::Skip,
        }
    }
}
