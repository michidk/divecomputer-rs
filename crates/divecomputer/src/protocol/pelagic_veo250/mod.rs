//! Oceanic Veo 250 serial download and pure dive parsing.
//!
//! Factual source: <https://michidk.github.io/divecomputer-rs/spec/families/pelagic-veo250.html>.
//! Enable `pelagic-veo250`. Configure the serial cable at 9600 8N1, assert DTR,
//! pulse RTS low for 100 ms, then high for 100 ms before connecting.
pub(crate) mod common;
mod log;
use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::error::invalid;
use crate::{
    Error, Result,
    dive::RawDive,
    transport::{ByteStream, Clock},
};
use alloc::vec::Vec;
pub use common::decode_blocks;
use common::{Cable, Serial, VEO};
use core::{ops::ControlFlow, time::Duration};
pub use log::parse;

/// Models that use the Veo 250 record format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Genesis React Pro, 4247.
    ReactPro,
    /// Oceanic Veo 200, 424B.
    Veo200,
    /// Oceanic Veo 250, 424C.
    Veo250,
    /// Seemann XP5, 4251.
    Xp5,
    /// Oceanic Veo 180, 4252.
    Veo180,
    /// Aeris XR-2, 4255.
    Xr2,
    /// Sherwood Insight, 425A.
    Insight,
    /// Hollis DG02, 4352.
    Dg02,
    /// Genesis React Pro White, 4354; download uses Atom2.
    ReactProWhite,
}
impl Model {
    /// Validates a model code from this family's documented model table.
    ///
    /// # Errors
    /// Returns unsupported for unknown codes or codes belonging to another family.
    pub fn from_code(code: u16) -> Result<Self> {
        [
            Self::ReactPro,
            Self::Veo200,
            Self::Veo250,
            Self::Xp5,
            Self::Veo180,
            Self::Xr2,
            Self::Insight,
            Self::Dg02,
            Self::ReactProWhite,
        ]
        .into_iter()
        .find(|model| model.code() == code)
        .ok_or(Error::Unsupported("pelagic veo250 model code"))
    }

    /// The binary model code.
    #[must_use]
    pub const fn code(self) -> u16 {
        match self {
            Self::ReactPro => 0x4247,
            Self::Veo200 => 0x424b,
            Self::Veo250 => 0x424c,
            Self::Xp5 => 0x4251,
            Self::Veo180 => 0x4252,
            Self::Xr2 => 0x4255,
            Self::Insight => 0x425a,
            Self::Dg02 => 0x4352,
            Self::ReactProWhite => 0x4354,
        }
    }
}
/// Identification obtained from the version and device information pages.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Selected model.
    pub model: Model,
    /// Serial number decoded using S1.
    pub serial: u32,
    /// Unmodified version bytes.
    pub version: [u8; 16],
}
/// Sequential session on a configured serial byte stream.
pub struct Veo250<S, C> {
    inner: Serial<S, C>,
    identity: Option<Identity>,
}
impl<S: ByteStream, C: Clock> Veo250<S, C> {
    /// Initialises the cable, allowing a completely absent cable response.
    ///
    /// # Errors
    /// Transport failures or a non-empty reply other than `PPS--OK_V2.00`.
    pub async fn connect(stream: S, clock: C) -> Result<Self> {
        let mut inner = Serial {
            stream,
            clock,
            cable: Cable::Veo,
            layout: VEO,
        };
        inner.stream.purge().await?;
        inner.stream.write(&[0x55, 0]).await?;
        // Only a timeout before any byte is accepted as an absent cable response.
        let mut first = [0];
        match inner.stream.read(&mut first, Duration::from_secs(3)).await {
            Err(Error::Timeout) => {}
            Ok(1) => {
                let rest = inner.exact(12, Duration::from_secs(3)).await?;
                let mut reply = Vec::from(first);
                reply.extend(rest);
                if reply != b"PPS--OK_V2.00" {
                    return Err(invalid("Veo cable reply"));
                }
            }
            Ok(_) => return Err(invalid("Veo cable read count")),
            Err(error) => return Err(error),
        }
        inner.clock.sleep(Duration::from_millis(100)).await;
        Ok(Self {
            inner,
            identity: None,
        })
    }
    /// Reads and checks the version and S1 serial page.
    ///
    /// # Errors
    /// Unknown version, inconsistent model, invalid serial, checksums or transport errors.
    pub async fn identify(&mut self) -> Result<Identity> {
        let bytes = self
            .inner
            .blocks(&[0x90, 0], 16, 1, false, Some(0xa5))
            .await?;
        let version = *bytes
            .first_chunk::<16>()
            .ok_or_else(|| invalid("Veo version length"))?;
        let candidates: [(&[u8], Model); 8] = [
            (b"GENREACT", Model::ReactPro),
            (b"VEO 200 R", Model::Veo200),
            (b"VEO 250 R", Model::Veo250),
            (b"SEEMANN R", Model::Xp5),
            (b"VEO 180 R", Model::Veo180),
            (b"AERISXR2", Model::Xr2),
            (b"INSIGHT R", Model::Insight),
            (b"HO DGO2 R", Model::Dg02),
        ];
        let model = candidates
            .iter()
            .find_map(|(prefix, model)| version.starts_with(prefix).then_some(*model))
            .ok_or(Error::Unsupported("Veo version string"))?;
        let info = self.inner.range(0, 16).await?;
        let code = u16::from_be_bytes([Reader::new(&info).u8(8)?, Reader::new(&info).u8(9)?]);
        if code != model.code() {
            return Err(invalid("Veo version/model disagreement"));
        }
        let digits = info.get(11..14).ok_or_else(|| invalid("Veo serial"))?;
        if digits.iter().any(|&d| d > 99) {
            return Err(invalid("S1 serial digit"));
        }
        let serial = digits.iter().fold(0u32, |serial, &digit| {
            serial.saturating_mul(100).saturating_add(u32::from(digit))
        });
        let identity = Identity {
            model,
            serial,
            version,
        };
        self.identity = Some(identity.clone());
        Ok(identity)
    }
    /// Downloads new dives newest first, checking cancellation before each page group.
    ///
    /// # Errors
    /// Identify first. Fingerprints must have 8 bytes. Invalid pointers, checksum and I/O failures.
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
    /// Sends quit without expecting a reply and returns the stream.
    ///
    /// # Errors
    /// Transport write failure.
    pub async fn close(mut self) -> Result<S> {
        self.inner.stream.write(&[0x98, 0]).await?;
        Ok(self.inner.stream)
    }
    /// Recovers the stream after an error, without sending quit.
    pub fn into_inner(self) -> S {
        self.inner.stream
    }
}

impl<S: crate::transport::SerialControl, C: Clock> Veo250<S, C> {
    /// Configures 9600 8N1, sets DTR, performs the RTS reset and initialises the cable.
    ///
    /// # Errors
    /// Serial configuration/line control, cable signature or transport failures.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        common::configure_serial(&mut stream, &clock, Duration::from_millis(100)).await?;
        Self::connect(stream, clock).await
    }
}
