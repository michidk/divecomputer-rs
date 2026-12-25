//! Explicit Cobalt download variants retained in raw backups.
use divecomputer::protocol::atomics_cobalt;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Short {
    AnyShort,
    Continue64,
}
impl Short {
    pub(crate) fn protocol(self) -> atomics_cobalt::ShortTransfer {
        match self {
            Self::AnyShort => atomics_cobalt::ShortTransfer::AnyShort,
            Self::Continue64 => atomics_cobalt::ShortTransfer::Continue64,
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Logbook {
    Dives,
    Simulator,
}
impl Logbook {
    pub(crate) fn protocol(self) -> atomics_cobalt::Log {
        match self {
            Self::Dives => atomics_cobalt::Log::Dives,
            Self::Simulator => atomics_cobalt::Log::Simulator,
        }
    }
}
