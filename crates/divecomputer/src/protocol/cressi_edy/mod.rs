//! Cressi Edy, Archimede and Tusa IQ-700 serial protocol.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/cressi-edy.html).
// Arithmetic is bounded by validated u16 lengths, model memory sizes and fixed layouts.
#![allow(clippy::arithmetic_side_effects)]
// Keep the Rust 1.85 MSRV; the suggested replacements require newer Rust.
#![allow(clippy::manual_is_multiple_of, clippy::chunks_exact_to_as_chunks)]

use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::civil::datetime;
use crate::download::Delivery;
use crate::error::invalid;
use crate::protocol::cressi_goa::shared;
pub use crate::transport::SerialControl as SerialPort;
use crate::transport::read_vec;
use crate::{
    Error, Result,
    dive::{Dive, DiveMode, Event, EventKind, RawDive},
    transport::Clock,
    units::Depth,
};
use alloc::{string::ToString, vec::Vec};
use core::ops::ControlFlow;
use core::time::Duration;
// Command bytes and integrity marker from the specification's Commands table.
const INIT: &[u8] = &[0x41, 0x42, 0x43];
const CMD_MODEL: u8 = 0x44;
const CMD_FAST_TRANSFER: u8 = 0x0c;
const CMD_READ_PAGE: u8 = 0x52;
const CMD_ARCHIMEDE_PREFIX: u8 = 0x45;
const CMD_QUIT: u8 = 0x46;
const TRAILER: u8 = 0x45;

/// Recognized model codes. Unknown codes are rejected rather than guessed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Edy, code 8.
    Edy,
    /// Archimede, code 1.
    Archimede,
    /// Tusa IQ-700, code 5.
    Iq700,
}
impl Model {
    fn layout(self) -> (usize, usize, usize, usize, usize) {
        match self {
            Self::Edy => (0x8000, 0x3fe0, 0x7f80, 0x7f80, 2),
            _ => (0x2000, 0, 0x1f60, 0x1f80, 1),
        }
    }
}
/// An identified session, owning a configurable serial adapter and a clock.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    model: Model,
    init: [u8; 3],
}
impl<S: SerialPort, C: Clock> Session<S, C> {
    /// Configures 1200 baud, performs echoed identification, then switches baud as needed.
    /// Fails on missing echoes, bad trailers or unknown models.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        shared::configure_port(&mut stream, 1200, true, false).await?;
        clock.sleep(Duration::from_millis(300)).await;
        stream.purge().await?;
        let response = command(&mut stream, &clock, INIT, 3, false).await?;
        let init = [
            Reader::new(&response).u8(0)?,
            Reader::new(&response).u8(1)?,
            Reader::new(&response).u8(2)?,
        ];
        // Keep the unknown init bytes instead of assigning a firmware interpretation.
        // A single initialization exchange is sufficient; no ignored handshake errors.
        let model = match Reader::new(&command(&mut stream, &clock, &[CMD_MODEL], 1, false).await?)
            .u8(0)?
        {
            1 => Model::Archimede,
            5 => Model::Iq700,
            8 => Model::Edy,
            _ => return Err(Error::Unsupported("Cressi Edy model code")),
        };
        if model != Model::Archimede {
            command(&mut stream, &clock, &[CMD_FAST_TRANSFER], 0, true).await?;
            shared::configure_port(&mut stream, 4800, true, false).await?;
            clock.sleep(Duration::from_millis(300)).await;
            stream.purge().await?;
        }
        Ok(Self {
            stream,
            clock,
            model,
            init,
        })
    }
    /// Identified model.
    pub const fn model(&self) -> Model {
        self.model
    }
    /// Unknown three-byte initialization response, without invented units.
    pub const fn initialization(&self) -> &[u8; 3] {
        &self.init
    }
    /// Reads the entire model-specific memory using checked echoed page requests.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn dump(&mut self) -> Result<Vec<u8>> {
        let (size, _, _, _, _) = self.model.layout();
        let mut dump = Vec::with_capacity(size);
        let step = if self.model == Model::Archimede {
            32
        } else {
            128
        };
        for at in (0..size).step_by(step) {
            let page = u16::try_from(at / 32).map_err(|_| invalid("page address"))?;
            let cmd = if self.model == Model::Archimede {
                alloc::vec![
                    CMD_ARCHIMEDE_PREFIX,
                    CMD_READ_PAGE,
                    u8::try_from(page).map_err(|_| invalid("Archimede page"))?
                ]
            } else {
                let [hi, lo] = page.to_be_bytes();
                alloc::vec![CMD_READ_PAGE, hi, lo]
            };
            let mut block = command(&mut self.stream, &self.clock, &cmd, step, true).await?;
            if self.model == Model::Archimede {
                for b in &mut block {
                    *b = b.rotate_left(4);
                }
            }
            dump.extend_from_slice(&block);
        }
        Ok(dump)
    }
    /// Downloads dives newest first, stopping at the optional 16-byte fingerprint.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        for dive in extract(self.model, &self.dump().await?, fingerprint)? {
            if delivery.push(dive).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
    /// Sends the echoed quit command and returns the adapter.
    ///
    /// # Errors
    ///
    /// Returns transport errors, timeouts, or a protocol error when a reply fails validation.
    pub async fn close(mut self) -> Result<S> {
        command(&mut self.stream, &self.clock, &[CMD_QUIT], 0, false).await?;
        Ok(self.stream)
    }
}
async fn command<S: SerialPort, C: Clock>(
    s: &mut S,
    c: &C,
    cmd: &[u8],
    n: usize,
    trailer: bool,
) -> Result<Vec<u8>> {
    for attempt in 0..5 {
        let result = async {
            for b in cmd {
                s.write(&[*b]).await?;
                if read_vec(s, 1, Duration::from_secs(1)).await? != [*b] {
                    return Err(invalid("command echo"));
                }
            }
            let data = read_vec(s, n, Duration::from_secs(1)).await?;
            if trailer && read_vec(s, 1, Duration::from_secs(1)).await? != [TRAILER] {
                return Err(invalid("page trailer"));
            }
            Ok(data)
        }
        .await;
        match result {
            Ok(data) => return Ok(data),
            Err(e) if attempt == 4 => return Err(e),
            Err(Error::Timeout | Error::Protocol(_)) => {
                c.sleep(Duration::from_millis(300)).await;
                s.purge().await?;
            }
            Err(e) => return Err(e),
        }
    }
    Err(invalid("retry exhausted"))
}
/// Extracts the checked logbook/profile ring from a full memory image.
/// Unknown bytes stay in each returned raw dive. Invalid pointers are errors.
///
/// # Errors
///
/// Returns a protocol error for malformed lengths, integrity fields, pointers or record context.
pub fn extract(model: Model, data: &[u8], fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    if fingerprint.is_some_and(|f| f.len() != 16) {
        return Err(invalid("fingerprint must contain 16 bytes"));
    }
    let (size, start, end, log, width) = model.layout();
    if data.len() != size {
        return Err(invalid("memory size"));
    }
    let block = Reader::new(data).slice(log, 128)?;
    let ctrl = if width == 2 { 0x7c } else { 0x3c };
    let last = usize::from(Reader::new(block).u8(ctrl)?);
    if last == 255 {
        return Ok(Vec::new());
    }
    let first = usize::from(Reader::new(block).u8(ctrl + 1)?);
    if last >= 60 || first >= 60 {
        return Err(invalid("logbook slot"));
    }
    let pointer = |at| -> Result<usize> {
        let p = if width == 2 {
            usize::from(Reader::new(block).u16_le(at)?)
        } else {
            usize::from(Reader::new(block).u8(at)?)
        };
        start
            .checked_add(p.checked_mul(32).ok_or_else(|| invalid("page overflow"))?)
            .ok_or_else(|| invalid("pointer overflow"))
    };
    let mut prev = pointer(ctrl + 2)?;
    if prev < start || prev > end {
        return Err(invalid("profile end pointer"));
    }
    let mut result = Vec::new();
    let mut used = 0;
    let size = end - start;
    for i in 0..=((last + 60 - first) % 60) {
        let slot = (last + 60 - i) % 60;
        let cur = pointer(slot * width)?;
        if cur < start || cur >= end {
            return Err(invalid("profile pointer"));
        }
        let mut len = (prev + size - cur) % size;
        if len == 0 {
            len = size;
        }
        used += len;
        if used > size {
            break;
        }
        let raw = shared::ring(data, start, end, cur, len)?;
        let fp = Reader::new(&raw).slice(0, 16)?;
        if Some(fp) == fingerprint {
            break;
        }
        Reader::new(&raw).slice(0, 32)?;
        result.push(RawDive::new(fp.to_vec(), raw));
        prev = cur;
    }
    Ok(result)
}
fn digits(data: &[u8], pos: usize, n: usize) -> Result<u16> {
    let mut value = 0u16;
    for p in pos..pos + n {
        let b = Reader::new(data).u8(p / 2)?;
        let d = if p % 2 == 0 { b >> 4 } else { b & 15 };
        if d > 9 {
            return Err(invalid("nondecimal nibble"));
        }
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(u16::from(d)))
            .ok_or_else(|| invalid("decimal overflow"))?;
    }
    Ok(value)
}
/// Parses a raw header and profile. Unknown sample extensions remain in the caller's raw data.
/// The uncertain minimum-temperature field stays raw. Edy duration follows the
/// primary minutes/seconds interpretation in the specification.
///
/// # Errors
///
/// Returns unsupported for unknown layouts, or a protocol error for invalid lengths, checksums, dates or sample fields.
pub fn parse(model: Model, data: &[u8]) -> Result<Dive> {
    let (_, start, end, _, _) = model.layout();
    let layout = match model {
        Model::Edy => LogModel::Edy,
        Model::Archimede => LogModel::Archimede,
        Model::Iq700 => LogModel::Iq700,
    };
    parse_log(layout, data, end - start)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogModel {
    Edy,
    Archimede,
    Iq700,
    #[cfg(feature = "zeagle-n2ition3")]
    Zeagle,
}
impl LogModel {
    fn has_sample_gas(self) -> bool {
        match self {
            Self::Edy => true,
            #[cfg(feature = "zeagle-n2ition3")]
            Self::Zeagle => true,
            _ => false,
        }
    }
}
#[cfg(feature = "zeagle-n2ition3")]
pub(crate) fn parse_zeagle(data: &[u8]) -> Result<Dive> {
    parse_log(LogModel::Zeagle, data, 16_160)
}

fn parse_log(model: LogModel, data: &[u8], profile_limit: usize) -> Result<Dive> {
    let r = Reader::new(data);
    r.slice(0, 32)?;
    if data.len() > profile_limit {
        return Err(invalid("dive exceeds model profile ring"));
    }
    let arch = model == LogModel::Archimede;
    let (avg, max, year, month, day, hour, minute, duration, gases) = if arch {
        (22, 9, 2, 5, 6, 25, 27, 29, alloc::vec![43])
    } else {
        (1, 5, 8, 10, 11, 28, 30, 25, alloc::vec![46, 44, 42])
    };
    let mut dive = Dive::default();
    dive.mode = Some(DiveMode::OpenCircuit);
    dive.device.brand = Some(
        if model == LogModel::Iq700 {
            "Tusa"
        } else {
            "Cressi"
        }
        .to_string(),
    );
    dive.device.model = Some(
        match model {
            LogModel::Edy => "Edy",
            LogModel::Archimede => "Archimede",
            LogModel::Iq700 => "IQ-700",
            #[cfg(feature = "zeagle-n2ition3")]
            LogModel::Zeagle => "N2iTiON3 family",
        }
        .to_string(),
    );
    let mb = r.u8(month / 2)?;
    let m = if month % 2 == 0 { mb >> 4 } else { mb & 15 };
    dive.start = Some(datetime(
        2000 + digits(data, year, 2)?,
        u16::from(m),
        digits(data, day, 2)?,
        digits(data, hour, 2)?,
        digits(data, minute, 2)?,
        0,
    )?);
    dive.avg_depth = Some(Depth::from_metres(f64::from(digits(data, avg, 3)?) / 10.0));
    dive.max_depth = Some(Depth::from_metres(f64::from(digits(data, max, 3)?) / 10.0));
    let duration_digits = u64::from(digits(data, duration, 3)?);
    let seconds = if model == LogModel::Edy {
        let seconds = duration_digits % 100;
        if seconds >= 60 {
            return Err(invalid("Edy duration seconds"));
        }
        (duration_digits / 100) * 60 + seconds
    } else {
        duration_digits * 60
    };
    dive.duration = Some(Duration::from_secs(seconds));
    #[cfg(feature = "zeagle-n2ition3")]
    if model == LogModel::Zeagle {
        dive.device.brand = Some("Zeagle / Apeks / Dive Rite / Scubapro".to_string());
        dive.min_temperature = Some(crate::units::Temperature::from_celsius(
            f64::from(digits(data, 22, 3)?) / 10.0,
        ));
    }
    parse_gases(data, gases, &mut dive)?;
    let interval = match model {
        LogModel::Edy => 1,
        LogModel::Iq700 if r.u8(7)? & 0x40 != 0 => 15,
        _ => 30,
    };
    let mut pos = 32;
    let mut time = 0u64;
    let mut previous = None;
    while pos < data.len() {
        let b = r.u8(pos)?;
        if b == 255 {
            break;
        }
        let size = if b & 0x80 != 0 { 6 } else { 2 };
        r.slice(pos, size)?;
        let gas = if model.has_sample_gas() {
            usize::from((b >> 5) & 3)
        } else {
            0
        };
        if gas >= dive.gas_mixes.len() {
            return Err(invalid("sample gas index"));
        }
        time += interval;
        let t = Duration::from_secs(time);
        shared::sample(&mut dive, t, digits(r.slice(pos, 2)?, 1, 3)?);
        if previous != Some(gas) {
            dive.events
                .push(Event::new(t, EventKind::GasSwitch { gas_mix: gas }));
            previous = Some(gas);
        }
        pos += size;
    }
    Ok(dive)
}

fn parse_gases(
    data: &[u8],
    positions: impl IntoIterator<Item = usize>,
    dive: &mut Dive,
) -> Result<()> {
    for p in positions {
        if Reader::new(data).u8(p / 2)? >> 4 == 15 && p % 2 == 0
            || p % 2 == 1 && Reader::new(data).u8(p / 2)? & 15 == 15
        {
            break;
        }
        dive.gas_mixes.push(shared::gas(
            u8::try_from(digits(data, p, 2)?).map_err(|_| invalid("gas digits"))?,
        )?);
    }
    Ok(())
}
