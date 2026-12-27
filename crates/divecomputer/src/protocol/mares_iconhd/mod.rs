//! Mares memory sessions and pure log parsing.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/mares-iconhd.html).
use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Result,
    dive::RawDive,
    transport::{ByteStream, Clock},
};
use alloc::{string::String, vec::Vec};
use core::ops::ControlFlow;
mod identity;
pub use identity::Product;
mod parser;
pub mod wire;
pub use parser::parse;
use wire::linear_ring;

/// Shared Mares BLE service UUID (family specification, Transport parameters / BLE).
pub const SERVICE_UUID: &str = "544e326b-5b72-c6b0-1c46-41c1bc448118";
/// Host-to-device characteristic, using writes with response.
pub const WRITE_UUID: &str = "99a91ebd-b21f-1689-bb43-681f1f55e966";
/// Device-to-host notification characteristic.
pub const NOTIFY_UUID: &str = "1d1aae28-d2a8-91a1-1242-9d2973fbe571";

/// Supported memory layouts. Select explicitly when the product name is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Icon HD, 1 MiB memory.
    IconHd,
    /// Icon HD with air integration.
    IconHdNet,
    /// Matrix, whose profile ends before memory end.
    Matrix,
    /// Puck Pro, Puck 2 or Nemo Wide 2.
    Puck,
    /// Quad with 256 KiB flash.
    Quad,
    /// Quad with 1 MiB flash.
    QuadLarge,
    /// Quad Air.
    QuadAir,
    /// Smart.
    Smart,
    /// Smart Air.
    SmartAir,
    /// Smart Apnea.
    SmartApnea,
}
impl Model {
    fn memory(self) -> usize {
        if matches!(
            self,
            Self::IconHd | Self::IconHdNet | Self::QuadAir | Self::SmartAir | Self::QuadLarge
        ) {
            0x0010_0000
        } else {
            0x40000
        }
    }
    fn begin(self) -> usize {
        if matches!(self, Self::IconHdNet | Self::QuadAir | Self::SmartAir) {
            0xe000
        } else {
            0xa000
        }
    }
    fn end(self) -> usize {
        if self == Self::Matrix {
            0x3e000
        } else {
            self.memory()
        }
    }
    fn smart(self) -> bool {
        matches!(self, Self::Smart | Self::SmartAir | Self::SmartApnea)
    }
    fn integrated(self) -> bool {
        matches!(self, Self::IconHdNet | Self::QuadAir | Self::SmartAir)
    }
    fn tail(self) -> usize {
        match self {
            Self::Smart | Self::SmartAir => 4,
            Self::SmartApnea => 6,
            Self::IconHdNet => 128,
            Self::QuadAir => 132,
            _ => 92,
        }
    }
    fn layout(self, mode: u16) -> (usize, usize, usize) {
        match (self, mode) {
            (Self::SmartApnea, _) => (80, 14, 64),
            (Self::Smart, 3) => (46, 6, 32),
            (Self::SmartAir, 3) => (48, 6, 34),
            (Self::SmartAir, _) => (132, 12, 2),
            (Self::Smart, _) => (92, 8, 2),
            (Self::IconHdNet, _) => (128, 12, 6),
            (Self::QuadAir, _) => (132, 12, 6),
            _ => (92, 8, 6),
        }
    }
}
/// Offline context; serial is optional because its memory location is disputed.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Context {
    /// Selected memory format.
    pub model: Model,
    /// Caller-confirmed device serial, if known.
    pub serial: Option<String>,
}
impl Context {
    /// Creates parser context without inventing identity.
    #[must_use]
    pub const fn new(model: Model) -> Self {
        Self {
            model,
            serial: None,
        }
    }
}

/// Memory-download session; line configuration and transport disconnection belong to caller.
pub struct Session<S, C> {
    link: wire::SessionLink<S, C>,
    model: Model,
    ble: bool,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Wraps a configured 115200 8E1 stream or subscribed BLE stream.
    pub const fn new(stream: S, clock: C, model: Model, mode: wire::Mode) -> Self {
        Self {
            link: wire::SessionLink::new(stream, clock, mode),
            model,
            ble: !matches!(mode, wire::Mode::Serial),
        }
    }
    /// Purges and returns the 140-byte version payload, retaining undecoded identity fields.
    ///
    /// # Errors
    /// Returns transport, framing and unexpected reply-length errors.
    pub async fn version(&mut self) -> Result<Vec<u8>> {
        self.link.purge().await?;
        self.link.command(0xc2, &[], 140).await
    }
    /// Dumps the selected memory layout. BLE reads are capped at 128 bytes.
    ///
    /// # Errors
    /// Returns transport errors, invalid framing or failed-session errors.
    pub async fn dump(&mut self) -> Result<Vec<u8>> {
        let size = self.model.memory();
        let chunk = if self.ble {
            128
        } else if matches!(self.model, Model::IconHd | Model::IconHdNet) {
            4096
        } else {
            256
        };
        let mut image = Vec::with_capacity(size);
        for address in (0..size).step_by(chunk) {
            let n = size.saturating_sub(address).min(chunk);
            let mut arguments = u32::try_from(address)
                .map_err(|_| invalid("memory address"))?
                .to_le_bytes()
                .to_vec();
            arguments.extend_from_slice(
                &u32::try_from(n)
                    .map_err(|_| invalid("memory length"))?
                    .to_le_bytes(),
            );
            image.extend_from_slice(&self.link.command(0xe7, &arguments, n).await?);
        }
        Ok(image)
    }
    /// Downloads newest first, stopping on the known ten-byte timestamp or callback break.
    /// The dump completes before callbacks; interrupted command futures require reconnect.
    ///
    /// # Errors
    /// Returns transport errors or malformed memory/logbook/profile data.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        let image = self.dump().await?;
        for record in extract(&image, self.model, fingerprint)? {
            if delivery.push(record).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
    /// Returns the configured transport and clock. There is no logout command.
    pub fn into_inner(self) -> (S, C) {
        self.link.into_inner()
    }
}

fn tail_info(data: &[u8], model: Model) -> Result<(u16, usize)> {
    let k = model.tail();
    let tail = data
        .get(data.len().saturating_sub(k)..)
        .ok_or_else(|| invalid("header tail"))?;
    if tail.len() != k {
        return Err(invalid("truncated header tail"));
    }
    let (t, n) = if model.smart() {
        let e = k.saturating_sub(if model == Model::SmartApnea { 2 } else { 0 });
        (
            Reader::new(tail).u16_le(e.saturating_sub(2))?,
            Reader::new(tail).u16_le(e.saturating_sub(4))?,
        )
    } else {
        (Reader::new(tail).u16_le(0)?, Reader::new(tail).u16_le(2)?)
    };
    Ok((t, usize::from(n)))
}
fn record_length(data: &[u8], model: Model) -> Result<(usize, usize, usize, u16)> {
    let (kind, count) = tail_info(data, model)?;
    let mode = kind & 3;
    let (header_size, sample_size, fingerprint_offset) = model.layout(mode);
    let mut total = 4usize
        .saturating_add(header_size)
        .saturating_add(count.saturating_mul(sample_size));
    if model.integrated() && mode != 3 {
        total = total.saturating_add((count / 4).saturating_mul(8));
    }
    if model == Model::SmartApnea {
        let header = data
            .get(
                data.len()
                    .checked_sub(header_size)
                    .ok_or_else(|| invalid("apnea header"))?..,
            )
            .ok_or_else(|| invalid("apnea header"))?;
        let rate = 1usize
            .checked_shl(u32::from((Reader::new(header).u16_le(28)? >> 9) & 3))
            .ok_or_else(|| invalid("apnea rate"))?;
        let seconds = usize::try_from(Reader::new(header).u32_le(36)?)
            .map_err(|_| invalid("apnea duration"))?;
        total = total
            .checked_add(
                seconds
                    .checked_mul(rate)
                    .and_then(|v| v.checked_mul(2))
                    .ok_or_else(|| invalid("apnea profile overflow"))?,
            )
            .ok_or_else(|| invalid("record overflow"))?;
    }
    Ok((total, header_size, fingerprint_offset, kind))
}
/// Extracts newest-first records from a complete memory dump, validating ring pointers,
/// record lengths and fingerprints. Unwritten or partly overwritten tails stop traversal.
///
/// # Errors
/// Rejects invalid memory sizes, pointers, fingerprints and record lengths.
pub fn extract(image: &[u8], model: Model, fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    if image.len() != model.memory() {
        return Err(invalid("memory dump size"));
    }
    if fingerprint.is_some_and(|f| f.len() != 10) {
        return Err(invalid("fingerprint length must be ten"));
    }
    let first = Reader::new(image).u32_le(0x2001)?;
    let valid =
        |p: u32| usize::try_from(p).is_ok_and(|v| (model.begin()..model.end()).contains(&v));
    let cursor = if valid(first) {
        first
    } else {
        let fallback = Reader::new(image).u32_le(0x3001)?;
        if valid(fallback) {
            fallback
        } else if first == u32::MAX {
            return Ok(Vec::new());
        } else {
            return Err(invalid("both profile pointers out of range"));
        }
    };
    let ring = linear_ring(
        image,
        model.begin(),
        model.end(),
        usize::try_from(cursor).map_err(|_| invalid("cursor"))?,
    )?;
    let mut pos = ring.len();
    let mut records = Vec::new();
    while pos >= model.tail() {
        let tail = ring.get(..pos).ok_or_else(|| invalid("ring position"))?;
        let (t, n) = tail_info(tail, model)?;
        if t == u16::MAX || n == usize::from(u16::MAX) {
            break;
        }
        let (total, h, f, _) = record_length(tail, model)?;
        if total > pos {
            break;
        }
        let begin = pos.saturating_sub(total);
        let record = ring.get(begin..pos).ok_or_else(|| invalid("dive range"))?;
        if usize::try_from(Reader::new(record).u32_le(0)?).ok() != Some(total) {
            return Err(invalid("stored record length mismatch"));
        }
        let fp = Reader::new(record)
            .field::<10>(total.saturating_sub(h).saturating_add(f))?
            .to_vec();
        if fingerprint == Some(fp.as_slice()) {
            break;
        }
        records.push(RawDive::new(fp, record.to_vec()));
        pos = begin;
    }
    Ok(records)
}

impl<S: crate::transport::SerialControl, C: Clock> Session<S, C> {
    /// Configures a serial link with the documented binary Mares settings.
    ///
    /// # Errors
    /// Propagates unsupported serial control and transport failures.
    pub async fn open_serial(mut stream: S, clock: C, model: Model) -> Result<Self> {
        wire::configure_serial(&mut stream).await?;
        Ok(Self::new(stream, clock, model, wire::Mode::Serial))
    }
}
