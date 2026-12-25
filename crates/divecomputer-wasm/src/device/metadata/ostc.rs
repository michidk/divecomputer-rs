//! Explicit OSTC interpretations retained in raw browser backups.
use divecomputer::protocol::hw_ostc3;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Generation {
    HwOs,
    Ostc4Or5,
    Frog,
}
impl Generation {
    pub(crate) const fn wire(self) -> hw_ostc3::Generation {
        match self {
            Self::HwOs => hw_ostc3::Generation::HwOs,
            Self::Ostc4Or5 => hw_ostc3::Generation::Ostc4Or5,
            Self::Frog => hw_ostc3::Generation::Frog,
        }
    }
    pub(crate) const fn log(self) -> hw_ostc3::LogFamily {
        match self {
            Self::HwOs => hw_ostc3::LogFamily::HwOs,
            Self::Ostc4Or5 => hw_ostc3::LogFamily::Ostc4Or5,
            Self::Frog => hw_ostc3::LogFamily::Frog,
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum DatePolicy {
    TotalRoundedMinutes,
    DiveTime,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PressureUnit {
    Bar,
    Decibar,
}
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Options {
    pub(crate) date_policy: Option<DatePolicy>,
    pub(crate) tank_pressure_unit: Option<PressureUnit>,
    pub(crate) tolerate_missing_ppo2: bool,
    pub(crate) suppress_gnss_placeholder: bool,
}
impl Options {
    pub(crate) const fn protocol(self) -> hw_ostc3::ParseOptions {
        hw_ostc3::ParseOptions {
            date_policy: match self.date_policy {
                None => None,
                Some(DatePolicy::TotalRoundedMinutes) => {
                    Some(hw_ostc3::DatePolicy::TotalRoundedMinutes)
                }
                Some(DatePolicy::DiveTime) => Some(hw_ostc3::DatePolicy::DiveTime),
            },
            tank_pressure_unit: match self.tank_pressure_unit {
                None => None,
                Some(PressureUnit::Bar) => Some(hw_ostc3::PressureUnit::Bar),
                Some(PressureUnit::Decibar) => Some(hw_ostc3::PressureUnit::Decibar),
            },
            tolerate_missing_ppo2: self.tolerate_missing_ppo2,
            suppress_gnss_placeholder: self.suppress_gnss_placeholder,
        }
    }
}
