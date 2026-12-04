//! Explicit startup choice for the disputed Uwatec cradle handshake.
use divecomputer_protocol::uwatec_smart::Handshake;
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
