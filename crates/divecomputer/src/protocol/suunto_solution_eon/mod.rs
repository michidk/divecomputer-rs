//! Solution and Eon serial downloads and delta profiles.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/suunto-solution-eon.html).
// All arithmetic operates on fixed memory sizes or bounded byte fields.
#![allow(clippy::arithmetic_side_effects)]
pub(crate) mod shared;
use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::download::Delivery;
use crate::error::invalid;
use crate::transport::read_vec;
use crate::{Result, checksum::Sum8, dive::RawDive, transport::Clock};
use alloc::{vec, vec::Vec};
use core::ops::ControlFlow;
use core::time::Duration;
use shared::ring;
pub use shared::{Parity, SerialPort};
pub(crate) mod parser;
pub use parser::parse;
/// Explicit family selection: these devices do not identify their model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// Original 256-byte Solution.
    Solution,
    /// Eon, Solution Alpha or Solution Nitrox.
    Eon,
}
/// Serial session. Call `close` even after an operation fails or callback cancellation.
pub struct Session<S, C> {
    stream: S,
    _clock: C,
    model: Model,
    failed: bool,
}
impl<S: SerialPort, C: Clock> Session<S, C> {
    /// Configures 1200 baud 8N2, clears RTS, and powers the Solution cable.
    /// # Errors
    /// Returns serial setup errors; DTR is cleared if setup fails.
    pub async fn open(mut stream: S, clock: C, model: Model) -> Result<Self> {
        let result = async {
            let mut settings = crate::transport::SerialSettings::new(1200)?;
            settings.stop_bits = crate::transport::StopBits::Two;
            stream.configure(settings).await?;
            stream.set_rts(false).await?;
            if model == Model::Solution {
                stream.set_dtr(true).await?;
            }
            stream.purge().await
        }
        .await;
        if let Err(e) = result {
            let _ = stream.set_dtr(false).await;
            return Err(e);
        }
        Ok(Self {
            stream,
            _clock: clock,
            model,
            failed: false,
        })
    }
    /// Retrieves the complete memory image, strictly checking Solution dialogue copies.
    /// # Errors
    /// Returns transport, checksum or handshake errors. Reconnect after failure.
    pub async fn dump(&mut self) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("session failed; reconnect"));
        }
        self.failed = true;
        let data = match self.model {
            Model::Eon => {
                self.stream.write(&[0x50]).await?;
                let reply = read_vec(&mut self.stream, 2305, Duration::from_millis(1000)).await?;
                let data = Reader::new(&reply).slice(0, 2304)?;
                if Sum8::of(data).value() != Reader::new(&reply).u8(2304)? {
                    return Err(invalid("Eon sum8"));
                }
                data.to_vec()
            }
            Model::Solution => {
                self.stream.write(&[0xff]).await?;
                expect(&mut self.stream, &[0x3f]).await?;
                self.stream.write(&[0x4d, 1, 1]).await?;
                let mut data = vec![0];
                for address in 1..=255u8 {
                    let reply = read_vec(&mut self.stream, 3, Duration::from_millis(1000)).await?;
                    if Reader::new(&reply).u8(0)? != 1 || Reader::new(&reply).u8(1)? != address {
                        return Err(invalid("Solution address announcement"));
                    }
                    let value = Reader::new(&reply).u8(2)?;
                    self.stream.write(&[address]).await?;
                    expect(&mut self.stream, &[value]).await?;
                    self.stream.write(&[0x0d]).await?;
                    data.push(value);
                }
                expect(&mut self.stream, &[2, 0, 0x80]).await?;
                self.stream.write(&[0x80]).await?;
                expect(&mut self.stream, &[0x80]).await?;
                self.stream.write(&[0x20]).await?;
                expect(&mut self.stream, &[0x3f]).await?;
                data
            }
        };
        self.failed = false;
        Ok(data)
    }
    /// Emits dives newest first, stopping before a matching five-byte Eon fingerprint
    /// or when the callback breaks. Solution has no fingerprint.
    /// # Errors
    /// Returns dump or malformed ring errors.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        validate_fingerprint(self.model, fingerprint)?;
        let image = self.dump().await?;
        for dive in extract(self.model, &image, fingerprint)? {
            if delivery.push(dive).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
    /// Clears DTR and returns the caller-owned adapter.
    /// # Errors
    /// Returns backend line-control errors.
    pub async fn close(mut self) -> Result<S> {
        self.stream.set_dtr(false).await?;
        Ok(self.stream)
    }
}
async fn expect(s: &mut impl SerialPort, want: &[u8]) -> Result<()> {
    if read_vec(s, want.len(), Duration::from_millis(1000)).await? != want {
        return Err(invalid("Solution dialogue mismatch"));
    }
    Ok(())
}
fn validate_fingerprint(model: Model, fp: Option<&[u8]>) -> Result<()> {
    if fp.is_some_and(|f| model == Model::Solution || f.len() != 5) {
        return Err(invalid("Solution has no fingerprint; Eon needs five bytes"));
    }
    Ok(())
}
/// Extracts raw chronological records from a complete memory image, newest first.
/// The unverified Solution boundary rule follows the documented two-byte lookahead.
/// # Errors
/// Rejects wrong image sizes, missing/multiple markers, invalid pointers/fingerprints
/// and truncated records. Unknown header bytes are preserved.
pub fn extract(model: Model, image: &[u8], fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    let image_reader = Reader::new(image);
    validate_fingerprint(model, fingerprint)?;
    let (start, end) = match model {
        Model::Solution => (0x20, 0x100),
        Model::Eon => (0x100, 0x900),
    };
    if image.len() != end {
        return Err(invalid("memory image size"));
    }
    let markers: Vec<_> = image_reader
        .slice(start, end - start)?
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (*b == 0x82).then_some(start + i))
        .collect();
    if markers.len() != 1 {
        return Err(invalid("expected one ring end marker"));
    }
    let eop = *markers.first().ok_or_else(|| invalid("ring marker"))?;
    if model == Model::Solution && usize::from(image_reader.u8(0x18)?) != eop {
        return Err(invalid("Solution end pointer"));
    }
    let size = end - start;
    let mut out = Vec::new();
    if model == Model::Eon {
        let mut previous = eop;
        for step in 1..size {
            let cur = start + (eop - start + size - step) % size;
            let before = start + (cur - start + size - 3) % size;
            if image_reader.u8(before)? == 0x80 {
                let n = (previous + size - cur) % size;
                let data = ring(image, start, end, cur, n)?;
                // 80 can also occur in the nitrox flag or other header bytes.
                // Only a complete Eon record can establish a boundary; keep the
                // previous boundary while skipping these false candidates.
                if parse(Model::Eon, &data).is_err() {
                    continue;
                }
                let fp = Reader::new(&data).slice(6, 5)?;
                if Some(fp) == fingerprint {
                    break;
                }
                out.push(RawDive::new(fp.to_vec(), data));
                previous = cur;
            }
        }
    } else {
        let mut accumulated = Vec::new();
        for step in 1..size {
            let cur = start + (eop - start + step) % size;
            accumulated.push(image_reader.u8(cur)?);
            let ahead = start + (cur - start + 2) % size;
            if image_reader.u8(ahead)? == 0x80 {
                accumulated.reverse();
                Reader::new(&accumulated).slice(0, 5)?;
                out.push(RawDive::new(Vec::new(), core::mem::take(&mut accumulated)));
            }
        }
    }
    Ok(out)
}
