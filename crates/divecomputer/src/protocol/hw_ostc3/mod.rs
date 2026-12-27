//! `hwOS`/OSTC4/5 and Frog download-mode sessions, with a shared OSTC log parser.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/hw-ostc3.html).
// Protocol lengths are bounded by the 2 MiB ring and fixed 256-slot tables.
#![allow(clippy::arithmetic_side_effects)]
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Error, Result,
    bytes::Reader,
    dive::RawDive,
    ring::Ring,
    transport::{ByteStream, Clock, SerialControl, SerialSettings, read_exact},
};
use alloc::{vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
pub mod ble;
mod parser;
pub use parser::{DatePolicy, LogFamily, ParseOptions, PressureUnit, parse, parse_with_options};
const READY: u8 = 0x4d;
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_PROFILE: usize = 0x0020_0000;
/// Explicit generation selection, required because record/slot semantics differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generation {
    /// Eight-bit `hwOS` Tech or Sport.
    HwOs,
    /// OSTC 4 or 5, identified by hardware descriptor 3B.
    Ostc4Or5,
    /// Frog, with no BB or full-header echo and version22 logs.
    Frog,
}
/// Raw identity and optional reported hardware/features.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Serial from identity bytes0..2, little endian.
    pub serial: u16,
    /// Raw identity, retaining custom text and firmware bytes.
    pub raw: Vec<u8>,
    /// Hardware descriptor if the device supports a query.
    pub hardware: Option<u8>,
    /// Feature word from command60 when supported.
    pub features: Option<u16>,
    /// Model byte when command60 is supported.
    pub model: Option<u8>,
}
/// Header-table strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderMode {
    /// Try compact headers, falling back only on explicit unsupported.
    Automatic,
    /// Use full headers directly, required for Frog and old firmware.
    Full,
}
/// Explicit transfer choices for old or disputed firmware layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadOptions {
    /// Compact table or full-header selection.
    pub headers: HeaderMode,
    /// Apply the unconfirmed extra minus-three transfer correction
    /// for full-header `hwOS` firmware older than0.93. Required if such a header occurs.
    pub pre_093_extra_subtract: Option<bool>,
}
impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            headers: HeaderMode::Automatic,
            pre_093_extra_subtract: None,
        }
    }
}
/// Caller-owned download-mode stream. Serial and BLE adapters use the same engine.
pub struct Session<S, C> {
    stream: S,
    _clock: C,
    generation: Generation,
    identity: Identity,
    failed: bool,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Settles/purges an already configured byte stream, enters download mode and
    /// queries safe identity commands only. BLE adapters must establish credits first.
    /// # Errors
    /// Returns transport, echo/ready or generation-mismatch errors. Attempts FF exit
    /// after failed initialization. No service, write, simulator or firmware command is sent.
    pub async fn open(mut stream: S, clock: C, generation: Generation) -> Result<Self> {
        clock.sleep(Duration::from_millis(300)).await;
        stream.purge().await?;
        let mut session = Self {
            stream,
            _clock: clock,
            generation,
            identity: Identity {
                serial: 0,
                raw: Vec::new(),
                hardware: None,
                features: None,
                model: None,
            },
            failed: false,
        };
        let result = async {
            if generation == Generation::Frog {
                session.stream.write(&[0xbb]).await?;
                session.expect(READY).await?;
            } else {
                session.fixed(0xbb, &[], 0).await?;
            }
            let descriptor = if generation == Generation::Frog {
                None
            } else {
                match session.fixed(0x60, &[], 5).await {
                    Ok(data) => Some(data),
                    Err(Error::Unsupported(_)) => None,
                    Err(e) => return Err(e),
                }
            };
            let (hardware, features, model) = if let Some(data) = descriptor {
                let r = Reader::new(&data);
                if r.u8(0)? != 0 {
                    return Err(invalid("hardware descriptor high byte"));
                }
                (Some(r.u8(1)?), Some(r.u16_be(2)?), Some(r.u8(4)?))
            } else if generation == Generation::Frog {
                (None, None, None)
            } else {
                match session.fixed(0x6a, &[], 1).await {
                    Ok(data) => (Some(Reader::new(&data).u8(0)?), None, None),
                    Err(Error::Unsupported(_)) => (None, None, None),
                    Err(e) => return Err(e),
                }
            };
            if hardware.is_some_and(|h| (h == 0x3b) != (generation == Generation::Ostc4Or5)) {
                return Err(invalid(
                    "selected generation disagrees with hardware descriptor",
                ));
            }
            let raw = session
                .fixed(
                    0x69,
                    &[],
                    if generation == Generation::Frog {
                        17
                    } else {
                        64
                    },
                )
                .await?;
            Ok(Identity {
                serial: Reader::new(&raw).u16_le(0)?,
                raw,
                hardware,
                features,
                model,
            })
        }
        .await;
        match result {
            Ok(identity) => {
                session.identity = identity;
                Ok(session)
            }
            Err(e) => {
                let _ = session.stream.write(&[0xff]).await;
                Err(e)
            }
        }
    }
    /// Device identity without assigning unsupported meanings to custom text.
    pub const fn identity(&self) -> &Identity {
        &self.identity
    }
    /// Generation selected for this session.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }
    /// Downloads slots newest first, stopping at a five-byte fingerprint or callback
    /// break. Invalid/overwritten profiles retain their complete header only.
    /// # Errors
    /// Rejects echo/ready failures, corrupt table/header metadata, huge profile lengths,
    /// mismatched logbook identity, and ambiguous old-firmware transfer correction.
    pub async fn download(
        &mut self,
        options: DownloadOptions,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if fingerprint.is_some_and(|fp| fp.len() != 5) {
            return Err(invalid("fingerprint must contain five bytes"));
        }
        let mut compact = false;
        let mut table =
            if options.headers == HeaderMode::Automatic && self.generation != Generation::Frog {
                match self.fixed(0x6d, &[], 4096).await {
                    Ok(data) => {
                        compact = true;
                        data
                    }
                    Err(Error::Unsupported(_)) => self.fixed(0x61, &[], 65536).await?,
                    Err(e) => return Err(e),
                }
            } else {
                self.fixed(0x61, &[], 65536).await?
            };
        if compact
            && table
                .as_chunks::<16>()
                .0
                .iter()
                .any(|entry| !entry.iter().all(|b| *b == 0xff) && entry.last() == Some(&0xff))
        {
            table = self.fixed(0x61, &[], 65536).await?;
            compact = false;
        }
        let width = if compact { 16 } else { 256 };
        let mut entries = Vec::new();
        for slot in 0..256 {
            let header = Reader::new(&table).slice(slot * width, width)?;
            if header.iter().all(|b| *b == 0xff) {
                continue;
            }
            let meta = Metadata::new(header, compact, self.generation)?;
            entries.push((slot, meta));
        }
        if entries.is_empty() {
            return Ok(delivery.finish());
        }
        let newest = if self.generation == Generation::Ostc4Or5 {
            entries.last().map(|(slot, _)| *slot)
        } else {
            entries
                .iter()
                .max_by_key(|(_, m)| m.counter)
                .map(|(slot, _)| *slot)
        }
        .ok_or_else(|| invalid("newest slot"))?;
        for offset in 0..256 {
            let slot = (newest + 256 - offset) % 256;
            let Some((_, meta)) = entries.iter().find(|(i, _)| *i == slot) else {
                continue;
            };
            let entry = Reader::new(&table).slice(slot * width, width)?;
            if fingerprint == Some(meta.fingerprint.as_slice()) {
                break;
            }
            let raw = self.read_dive(slot, meta, entry, compact, options).await?;
            if delivery.push(raw).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
    async fn read_dive(
        &mut self,
        slot: usize,
        meta: &Metadata,
        entry: &[u8],
        compact: bool,
        options: DownloadOptions,
    ) -> Result<RawDive> {
        let mut expected = meta.profile_bytes;
        if !compact && self.generation == Generation::HwOs {
            let r = Reader::new(entry);
            let firmware = r.u16_be(48)?;
            if firmware < 0x005d
                && options.pre_093_extra_subtract.ok_or(Error::Unsupported(
                    "pre-0.93 transfer length requires explicit policy",
                ))?
            {
                expected = expected
                    .checked_sub(3)
                    .ok_or_else(|| invalid("old firmware profile length"))?;
            }
        }
        self.begin(0x66).await?;
        self.failed = true;
        self.stream
            .write(&[u8::try_from(slot).map_err(|_| invalid("slot number"))?])
            .await?;
        let mut header = vec![0; 256];
        read_exact(&mut self.stream, &mut header, TIMEOUT).await?;
        validate_header(&header, self.generation)?;
        let r = Reader::new(&header);
        if self.generation == Generation::HwOs
            && r.slice(2, 6)?.iter().all(|b| *b == 0)
            && u24(r, 9)? == 8
        {
            expected = 5;
        }
        if expected > MAX_PROFILE {
            return Err(invalid("profile exceeds ring"));
        }
        let mut profile = vec![0; expected];
        read_exact(&mut self.stream, &mut profile, TIMEOUT).await?;
        self.expect(READY).await?;
        self.failed = false;
        compare_header(entry, &header, compact, self.generation)?;
        let valid = profile.ends_with(&[0xfd, 0xfd])
            && (profile.len() == 2
                || if self.generation == Generation::Frog {
                    true
                } else {
                    let length = usize::try_from(u24(Reader::new(&profile), 0)?)
                        .map_err(|_| invalid("profile length"))?;
                    let announced =
                        usize::try_from(u24(r, 9)?).map_err(|_| invalid("header length"))?;
                    length
                        + if self.generation == Generation::Ostc4Or5 {
                            3
                        } else {
                            0
                        }
                        == announced
                });
        if valid {
            header.extend(profile);
        }
        Ok(RawDive::new(meta.fingerprint.to_vec(), header))
    }
    /// Sends FF and validates its echo, even after an earlier operation failed.
    /// # Errors
    /// Returns backend write/read errors or a wrong exit echo.
    pub async fn close(mut self) -> Result<S> {
        self.stream.write(&[0xff]).await?;
        self.expect(0xff).await?;
        Ok(self.stream)
    }
    async fn begin(&mut self, command: u8) -> Result<()> {
        if self.failed {
            return Err(invalid("session failed; reconnect"));
        }
        self.failed = true;
        self.stream.write(&[command]).await?;
        if self.generation == Generation::Frog && command == 0x61 {
            self.failed = false;
            return Ok(());
        }
        let mut echo = [0];
        read_exact(&mut self.stream, &mut echo, TIMEOUT).await?;
        match echo {
            [b] if b == command => {
                self.failed = false;
                Ok(())
            }
            [READY] => {
                self.failed = false;
                Err(Error::Unsupported("OSTC download command"))
            }
            _ => Err(invalid("command echo")),
        }
    }
    async fn expect(&mut self, expected: u8) -> Result<()> {
        let mut b = [0];
        read_exact(&mut self.stream, &mut b, TIMEOUT).await?;
        if b != [expected] {
            return Err(invalid("ready/echo byte"));
        }
        Ok(())
    }
    async fn fixed(&mut self, command: u8, parameters: &[u8], length: usize) -> Result<Vec<u8>> {
        self.begin(command).await?;
        self.failed = true;
        if !parameters.is_empty() {
            self.stream.write(parameters).await?;
        }
        let mut data = vec![0; length];
        read_exact(&mut self.stream, &mut data, TIMEOUT).await?;
        self.expect(READY).await?;
        self.failed = false;
        Ok(data)
    }
}
impl<S: SerialControl, C: Clock> Session<S, C> {
    /// Configures a serial adapter to 115200 baud with 8N1, then enters download mode.
    /// # Errors
    /// Returns serial configuration or session-open errors.
    pub async fn open_serial(mut stream: S, clock: C, generation: Generation) -> Result<Self> {
        stream.configure(SerialSettings::new(115_200)?).await?;
        Self::open(stream, clock, generation).await
    }
}
pub(crate) fn u24(reader: Reader<'_>, offset: usize) -> Result<u32> {
    let [low, middle, high] = reader.field::<3>(offset)?;
    Ok(u32::from_le_bytes([low, middle, high, 0]))
}
fn validate_header(data: &[u8], generation: Generation) -> Result<()> {
    let r = Reader::new(data);
    if data.len() != 256
        || r.slice(0, 2)? != [0xfa, 0xfa]
        || r.slice(254, 2)? != [0xfb, 0xfb]
        || !match generation {
            Generation::Frog => r.u8(8)? == 0x22,
            Generation::HwOs => matches!(r.u8(8)?, 0x23 | 0x24),
            Generation::Ostc4Or5 => r.u8(8)? == 0x24,
        }
    {
        return Err(invalid("header size/markers/version"));
    }
    Ok(())
}
struct Metadata {
    counter: u16,
    fingerprint: [u8; 5],
    profile_bytes: usize,
}
impl Metadata {
    fn new(data: &[u8], compact: bool, generation: Generation) -> Result<Self> {
        let r = Reader::new(data);
        if compact {
            if !matches!(r.u8(15)?, 0x23 | 0x24) {
                return Err(invalid("compact header version"));
            }
            let n = u24(r, 0)?
                .checked_sub(3)
                .ok_or_else(|| invalid("compact profile length"))?;
            let profile_bytes = usize::try_from(n).map_err(|_| invalid("profile length range"))?;
            if profile_bytes > MAX_PROFILE {
                return Err(invalid("profile exceeds ring"));
            }
            Ok(Self {
                counter: r.u16_le(13)?,
                fingerprint: r.field(3)?,
                profile_bytes,
            })
        } else {
            validate_header(data, generation)?;
            if generation == Generation::Frog {
                let ring = Ring::new(0, 0x0020_0000)?;
                let distance = ring.distance(u24(r, 2)?, u24(r, 5)?)?;
                let n = if distance == 0 {
                    0
                } else {
                    distance
                        .checked_sub(6)
                        .ok_or_else(|| invalid("Frog profile distance below six"))?
                };
                Ok(Self {
                    counter: r.u16_le(52)?,
                    fingerprint: r.field(9)?,
                    profile_bytes: usize::try_from(n).map_err(|_| invalid("Frog profile size"))?,
                })
            } else {
                let n = u24(r, 9)?
                    .checked_sub(3)
                    .ok_or_else(|| invalid("profile length below three"))?;
                if n > 0x0020_0000 {
                    return Err(invalid("profile exceeds ring"));
                }
                Ok(Self {
                    counter: r.u16_le(80)?,
                    fingerprint: r.field(12)?,
                    profile_bytes: usize::try_from(n).map_err(|_| invalid("profile size"))?,
                })
            }
        }
    }
}
fn compare_header(
    entry: &[u8],
    header: &[u8],
    compact: bool,
    generation: Generation,
) -> Result<()> {
    let a = Reader::new(entry);
    let b = Reader::new(header);
    let matches = if compact {
        a.u8(15)? == b.u8(8)?
            && a.slice(3, 10)? == b.slice(12, 10)?
            && a.u16_le(13)? == b.u16_le(80)?
    } else if generation == Generation::Frog {
        a.slice(8, 248)? == b.slice(8, 248)?
    } else {
        a.u8(8)? == b.u8(8)? && a.slice(12, 244)? == b.slice(12, 244)?
    };
    if !matches {
        return Err(invalid("downloaded header differs from logbook entry"));
    }
    Ok(())
}
