//! VT Pro / Aeris 500 AI serial downloads and pure record parsing.
//!
//! Source: <https://michidk.github.io/divecomputer-rs/spec/families/pelagic-vtpro.html>.
//! Enable `pelagic-vtpro` (which requires `pelagic-veo250` for the shared cable engine).
//! Configure 9600 baud 8N1, DTR high, RTS low 100 ms then high. Wait 100 ms
//! before connecting, or 1000 ms for 500 AI. The caller owns serial line control.
mod log;
use crate::bytes::Reader;
use crate::error::invalid;
pub use crate::protocol::pelagic_veo250::common::DownloadOutcome;
use crate::protocol::pelagic_veo250::common::{self, AI500, Cable, Serial, VT, WISDOM};
use crate::{
    Error, Result,
    dive::RawDive,
    transport::{ByteStream, Clock},
};
use core::{ops::ControlFlow, time::Duration};
pub use log::parse;

/// Model-specific layout and parser selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Aeris 500 AI, INTR cable and index-based logbook.
    Ai500,
    /// Oceanic Versa Pro.
    VersaPro,
    /// Aeris Atmos 2.
    Atmos2,
    /// Oceanic Pro Plus 2.
    ProPlus2,
    /// Aeris Atmos AI.
    AtmosAi,
    /// Oceanic VT Pro.
    VtPro,
    /// Sherwood Wisdom.
    Wisdom,
    /// Aeris Elite.
    Elite,
}
impl Model {
    /// Validates a model code from this family's documented model table.
    ///
    /// # Errors
    /// Returns unsupported for unknown codes or codes belonging to another family.
    pub fn from_code(code: u16) -> Result<Self> {
        [
            Self::Ai500,
            Self::VersaPro,
            Self::Atmos2,
            Self::ProPlus2,
            Self::AtmosAi,
            Self::VtPro,
            Self::Wisdom,
            Self::Elite,
        ]
        .into_iter()
        .find(|model| model.code() == code)
        .ok_or(Error::Unsupported("pelagic vtpro model code"))
    }

    /// Binary model code from the device information page.
    #[must_use]
    pub const fn code(self) -> u16 {
        match self {
            Self::Ai500 => 0x4151,
            Self::VersaPro => 0x4155,
            Self::Atmos2 => 0x4158,
            Self::ProPlus2 => 0x4159,
            Self::AtmosAi => 0x4244,
            Self::VtPro => 0x4245,
            Self::Wisdom => 0x4246,
            Self::Elite => 0x424f,
        }
    }
}
/// Device identity checked against its selected model.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Selected model.
    pub model: Model,
    /// S0 serial, or nibble-swapped S2 for 500 AI.
    pub serial: u32,
    /// Raw version string; zero-filled for 500 AI which has no version command.
    pub version: [u8; 16],
}
/// A sequential session over a configured legacy serial cable.
pub struct VtPro<S, C> {
    inner: Serial<S, C>,
    selected: Option<Model>,
    identity: Option<Identity>,
}
impl<S: ByteStream, C: Clock> VtPro<S, C> {
    /// Initialises MOD mode by default, or INTR when `model` is `Ai500`.
    ///
    /// # Errors
    /// Cable signature, download-mode checksum or transport failures.
    pub async fn connect(stream: S, clock: C, model: Option<Model>) -> Result<Self> {
        let ai = model == Some(Model::Ai500);
        let mut inner = Serial {
            stream,
            clock,
            cable: if ai { Cable::Ai500 } else { Cable::Vt },
            layout: if ai { AI500 } else { VT },
        };
        let reply = inner
            .raw(
                &[if ai { 0x20 } else { 0xaa }, 0],
                13,
                Duration::from_secs(3),
            )
            .await?;
        if reply.as_slice()
            != if ai {
                b"INTR-OK_V1.11"
            } else {
                b"MOD--OK_V2.00"
            }
        {
            return Err(invalid("VT cable reply"));
        }
        inner.blocks(&[0x88, 0], 8, 1, true, None).await?;
        Ok(Self {
            inner,
            selected: model,
            identity: None,
        })
    }
    /// Reads version halves, optionally calibrates, then checks model and serial.
    /// Calibration uses its documented nine-second timeout.
    ///
    /// # Errors
    /// Unknown/mismatched model, invalid serial, checksum, calibration or I/O errors.
    pub async fn identify(&mut self, calibrate: bool) -> Result<Identity> {
        let mut version = [0; 16];
        let ai = matches!(self.inner.cable, Cable::Ai500);
        let model = if ai {
            Model::Ai500
        } else {
            for (offset, part) in version.chunks_exact_mut(8).enumerate() {
                let address = if offset == 0 { 0 } else { 0x10 };
                let bytes = self
                    .inner
                    .blocks(&[0x72, 3, address, 0], 8, 1, true, Some(0x51))
                    .await?;
                part.copy_from_slice(&bytes);
            }
            let candidates: [(&[u8], Model); 7] = [
                (b"VERSAPRO", Model::VersaPro),
                (b"ATMOSTWO", Model::Atmos2),
                (b"PROPLUS2", Model::ProPlus2),
                (b"ATMOSAIR", Model::AtmosAi),
                (b"VTPRO", Model::VtPro),
                (b"WISDOM", Model::Wisdom),
                (b"ELITE", Model::Elite),
            ];
            candidates
                .iter()
                .find_map(|(prefix, model)| version.starts_with(prefix).then_some(*model))
                .ok_or(Error::Unsupported("VT version string"))?
        };
        if self.selected.is_some_and(|expected| expected != model) {
            return Err(invalid("selected VT model disagrees with version"));
        }
        self.inner.layout = match model {
            Model::Ai500 => AI500,
            Model::Wisdom => WISDOM,
            _ => VT,
        };
        if calibrate {
            let reply = self
                .inner
                .raw(&[0x18, 0], 3, Duration::from_secs(9))
                .await?;
            if reply.first() != Some(&0x5a) || reply.last() != Some(&0) {
                return Err(invalid("VT calibration status"));
            }
        }
        let info = self.inner.range(0, 16).await?;
        let code = u16::from_be_bytes([Reader::new(&info).u8(8)?, Reader::new(&info).u8(9)?]);
        if code != model.code() {
            return Err(invalid("VT model disagrees with device info"));
        }
        let mut serial = 0u32;
        for &digit in info
            .get(if ai { 11..14 } else { 10..13 })
            .ok_or_else(|| invalid("VT serial"))?
        {
            let digit = if ai { digit.rotate_left(4) } else { digit };
            serial = serial
                .saturating_mul(100)
                .saturating_add(u32::from(crate::bytes::bcd(digit)?));
        }
        let identity = Identity {
            model,
            serial,
            version,
        };
        self.identity = Some(identity.clone());
        Ok(identity)
    }
    /// Downloads new dives with entry fingerprints and cancellation between page groups.
    ///
    /// # Errors
    /// Identify first; malformed fingerprints, ring pointers, checksums or transport failures.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        if self.identity.is_none() {
            return Err(invalid("identify before download"));
        }
        self.inner.download(fingerprint, cancelled, on_dive).await
    }
    /// Sends quit, checks `5A 51`, and returns the stream.
    ///
    /// # Errors
    /// Wrong quit response or transport failure.
    pub async fn close(mut self) -> Result<S> {
        let reply = self
            .inner
            .raw(&[0x6a, 5, 0xa5, 0], 2, Duration::from_secs(3))
            .await?;
        if reply != [0x5a, 0x51] {
            return Err(invalid("VT quit reply"));
        }
        Ok(self.inner.stream)
    }
    /// Recovers the configured stream after an error without sending quit.
    pub fn into_inner(self) -> S {
        self.inner.stream
    }
}

impl<S: crate::transport::SerialControl, C: Clock> VtPro<S, C> {
    /// Configures 9600 8N1 and resets the cable before starting the session.
    /// Uses the documented 1000 ms settling delay for 500 AI, otherwise 100 ms.
    ///
    /// # Errors
    /// Serial configuration/line control, cable framing/checksum or transport failures.
    pub async fn open(mut stream: S, clock: C, model: Option<Model>) -> Result<Self> {
        let settle = Duration::from_millis(if model == Some(Model::Ai500) {
            1000
        } else {
            100
        });
        common::configure_serial(&mut stream, &clock, settle).await?;
        Self::connect(stream, clock, model).await
    }
}
