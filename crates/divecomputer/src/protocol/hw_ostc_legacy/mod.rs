//! PIC18 OSTC dump protocol and Frog access to the shared `hwOS` command engine.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/hw-ostc-legacy.html).
// Fixed dump lengths bound cursor arithmetic.
#![allow(clippy::arithmetic_side_effects)]
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
pub use crate::protocol::hw_ostc3::{DatePolicy, ParseOptions, PressureUnit};
use crate::{
    Error, Result,
    bytes::Reader,
    dive::{Dive, RawDive},
    transport::{ByteStream, Clock, SerialControl, SerialSettings, read_exact},
};
use alloc::{vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
/// Frog uses the `hwOS` engine with explicit [`crate::protocol::hw_ostc3::Generation::Frog`].
pub type FrogSession<S, C> = crate::protocol::hw_ostc3::Session<S, C>;
const PREFIX: usize = 266;
const TIMEOUT: Duration = Duration::from_secs(4);
/// Identity from a validated dump. Model numbers are a serial-threshold convention.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Device serial from internal EEPROM.
    pub serial: u16,
    /// Host convention:0 OSTC,1 Mk2,2 2N,3 2C.
    pub inferred_model: u8,
    /// Firmware major/minor, as a big-endian word.
    pub firmware: u16,
    /// Raw battery word, likely millivolts; no unit is asserted.
    pub battery_raw: u16,
}
/// Complete wire dump and identity. EEPROM and unknown bytes are preserved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryImage {
    /// Whole wire dump, including prefix and rotated ring.
    pub raw: Vec<u8>,
    /// Serial/firmware plus conventional model classification.
    pub identity: Identity,
}
/// Legacy serial session. Only the safe dump command61 is sent during download.
pub struct Session<S, C> {
    stream: S,
    _clock: C,
    failed: bool,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Waits 100 ms and purges a stream already configured to 115200 baud with 8N1.
    /// # Errors
    /// Returns backend purge errors. This performs no hardware probing.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        clock.sleep(Duration::from_millis(100)).await;
        stream.purge().await?;
        Ok(Self {
            stream,
            _clock: clock,
            failed: false,
        })
    }
    /// Sends61 and reads266bytes first, then the firmware-dependent32/64KiB ring.
    /// # Errors
    /// Rejects wrong preamble, truncated reads and a failed session.
    pub async fn dump(&mut self) -> Result<MemoryImage> {
        if self.failed {
            return Err(invalid("session failed; reconnect"));
        }
        self.failed = true;
        self.stream.write(&[0x61]).await?;
        let mut raw = vec![0; PREFIX];
        read_exact(&mut self.stream, &mut raw, TIMEOUT).await?;
        let (identity, size) = validate_prefix(&raw)?;
        let mut ring = vec![0; size];
        read_exact(&mut self.stream, &mut ring, TIMEOUT).await?;
        raw.extend(ring);
        self.failed = false;
        Ok(MemoryImage { raw, identity })
    }
    /// Downloads the complete dump then emits newest-first records until a matching
    /// five-byte end-time fingerprint or a callback break.
    /// Use [`Self::dump`] for the evidence image.
    /// # Errors
    /// Returns dump, marker/version, malformed-image or fingerprint errors.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        validate_fp(fingerprint)?;
        let image = self.dump().await?;
        for dive in extract(&image.raw, fingerprint)? {
            if delivery.push(dive).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
    /// Returns the caller-owned stream. Legacy PIC18 has no wire logout command.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.stream
    }
}
impl<S: SerialControl, C: Clock> Session<S, C> {
    /// Configures 115200 baud with 8N1 before opening the legacy dump session.
    /// # Errors
    /// Returns serial configuration or purge errors.
    pub async fn open_serial(mut stream: S, clock: C) -> Result<Self> {
        stream.configure(SerialSettings::new(115_200)?).await?;
        Self::open(stream, clock).await
    }
}
fn validate_fp(fp: Option<&[u8]>) -> Result<()> {
    if fp.is_some_and(|f| f.len() != 5) {
        return Err(invalid("fingerprint must contain five bytes"));
    }
    Ok(())
}
fn validate_prefix(raw: &[u8]) -> Result<(Identity, usize)> {
    let r = Reader::new(raw);
    if r.slice(0, 6)? != [0xaa, 0xaa, 0xaa, 0xaa, 0xaa, 0x55] {
        return Err(invalid("dump preamble"));
    }
    r.slice(0, PREFIX)?;
    let serial = r.u16_le(6)?;
    let firmware = r.u16_be(264)?;
    let inferred_model = match serial {
        0..=300 => 0,
        301..=2048 => 1,
        2049..=7000 => 2,
        _ => 3,
    };
    Ok((
        Identity {
            serial,
            inferred_model,
            firmware,
            battery_raw: r.u16_le(262)?,
        },
        if firmware > 0x015a { 65536 } else { 32768 },
    ))
}
/// Carves FAFA..FDFD records from the already rotated full dump, newest first.
/// Incomplete oldest records lacking an end marker before the next header are skipped.
/// # Errors
/// Rejects bad dump size/preamble, unknown record versions and invalid fingerprints.
pub fn extract(raw: &[u8], fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    validate_fp(fingerprint)?;
    let (_, size) = validate_prefix(raw)?;
    if raw.len() != PREFIX + size {
        return Err(invalid("dump size"));
    }
    let mut cursor = raw.len();
    let mut end = cursor;
    let mut out = Vec::new();
    while cursor > PREFIX {
        let search = Reader::new(raw).slice(PREFIX, cursor - PREFIX)?;
        let Some(offset) = search.windows(2).rposition(|w| w == [0xfa, 0xfa]) else {
            break;
        };
        let start = PREFIX + offset;
        let region = Reader::new(raw).slice(start, end - start)?;
        if let Some(stop) = region.windows(2).position(|w| w == [0xfd, 0xfd]) {
            let record = Reader::new(region).slice(0, stop + 2)?;
            let r = Reader::new(record);
            if !matches!(r.u8(2)?, 0x20 | 0x21) {
                return Err(Error::Unsupported("OSTC legacy log version"));
            }
            let fp = r.slice(3, 5)?;
            if fingerprint == Some(fp) {
                break;
            }
            out.push(RawDive::new(fp.to_vec(), record.to_vec()));
        }
        end = start;
        cursor = start;
    }
    Ok(out)
}
/// Parses a legacy20/21 record using the shared OSTC engine and explicit date policy.
/// # Errors
/// Returns shared parser validation/conversion errors.
pub fn parse(data: &[u8], options: ParseOptions) -> Result<Dive> {
    crate::protocol::hw_ostc3::parse_with_options(
        crate::protocol::hw_ostc3::LogFamily::Legacy,
        data,
        options,
    )
}
/// Parses Frog version22 records using the shared OSTC engine.
/// # Errors
/// Returns shared parser validation/conversion errors.
pub fn parse_frog(data: &[u8], options: ParseOptions) -> Result<Dive> {
    crate::protocol::hw_ostc3::parse_with_options(
        crate::protocol::hw_ostc3::LogFamily::Frog,
        data,
        options,
    )
}
