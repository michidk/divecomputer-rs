//! Vyper and Spyder half-duplex serial download and profile parsing.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/suunto-vyper.html).
// Bounded 8 KiB memory and byte-sized packet counts.
#![allow(clippy::arithmetic_side_effects)]
use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::download::Delivery;
use crate::error::invalid;
use crate::protocol::suunto_solution_eon::parser::parse_legacy;
pub use crate::protocol::suunto_solution_eon::{Parity, SerialPort};
use crate::transport::read_vec;
use crate::{
    Error, Result,
    checksum::Xor8,
    dive::{Dive, RawDive},
    transport::{Clock, SerialSettings},
};
use alloc::{string::String, vec::Vec};
use core::{fmt::Write, ops::ControlFlow, time::Duration};
/// Identity decoded from the common 20-byte identity window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Model code from the selected identity block.
    pub model: u8,
    /// Firmware byte, uninterpreted.
    pub firmware: u8,
    /// Decimal serial retaining leading zero groups.
    pub serial: String,
    /// Spyder layout selector.
    pub spyder: bool,
}
/// A sequential, caller-owned serial session. Close after failures to clear DTR.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    identity: Identity,
    failed: bool,
}
impl<S: SerialPort, C: Clock> Session<S, C> {
    /// Configures 2400 baud 8O1 and reads both candidate identity blocks.
    /// # Errors
    /// Returns line control, framing or unknown model errors. Clears DTR on failure.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        let result = async {
            let mut settings = SerialSettings::new(2400)?;
            settings.parity = Parity::Odd;
            stream.configure(settings).await?;
            stream.set_dtr(true).await?;
            clock.sleep(Duration::from_millis(500)).await;
            stream.purge().await?;
            send(&mut stream, &clock, &request(0x16, 20)).await?;
            let reply = read_vec(&mut stream, 25, Duration::from_millis(1000)).await?;
            validate_read(&reply, 0x16, 20)?;
            let data = Reader::new(&reply).slice(4, 20)?;
            let spyder = matches!(Reader::new(data).u8(14)?, 20 | 30 | 60);
            let at = if spyder { 0 } else { 14 };
            let model = Reader::new(data).u8(at)?;
            if !matches!(model, 1 | 3 | 4 | 5 | 10 | 11 | 12 | 13 | 22) || spyder != (model == 1) {
                return Err(Error::Unsupported("Suunto Vyper model"));
            }
            let mut serial = String::new();
            for b in Reader::new(data).slice(at + 2, 4)? {
                if *b > 99 {
                    return Err(invalid("serial decimal group"));
                }
                write!(serial, "{b:02}").map_err(|_| invalid("serial formatting"))?;
            }
            Ok(Identity {
                model,
                firmware: Reader::new(data).u8(at + 1)?,
                serial,
                spyder,
            })
        }
        .await;
        match result {
            Ok(identity) => Ok(Self {
                stream,
                clock,
                identity,
                failed: false,
            }),
            Err(e) => {
                let _ = stream.set_dtr(false).await;
                Err(e)
            }
        }
    }
    /// Identified model and serial.
    pub const fn identity(&self) -> &Identity {
        &self.identity
    }
    /// Reads addressed memory, splitting into packets of at most 32 bytes.
    /// # Errors
    /// Rejects out-of-memory ranges and failed or malformed exchanges.
    pub async fn read_memory(&mut self, address: u16, count: usize) -> Result<Vec<u8>> {
        if usize::from(address)
            .checked_add(count)
            .is_none_or(|end| end > 8192)
        {
            return Err(invalid("memory range"));
        }
        if self.failed {
            return Err(invalid("session failed; reconnect"));
        }
        self.failed = true;
        let mut data = Vec::new();
        while data.len() < count {
            let n = (count - data.len()).min(32);
            let at = address
                .checked_add(u16::try_from(data.len()).map_err(|_| invalid("address"))?)
                .ok_or_else(|| invalid("address overflow"))?;
            let n = u8::try_from(n).map_err(|_| invalid("count"))?;
            send(&mut self.stream, &self.clock, &request(at, n)).await?;
            let reply = read_vec(
                &mut self.stream,
                usize::from(n) + 5,
                Duration::from_millis(1000),
            )
            .await?;
            validate_read(&reply, at, n)?;
            data.extend_from_slice(Reader::new(&reply).slice(4, usize::from(n))?);
        }
        self.failed = false;
        Ok(data)
    }
    /// Streams newest dives, reversing each payload. A callback break cancels between
    /// complete dives. A zero packet discards an overwritten record and ends download.
    /// # Errors
    /// Rejects malformed packets, truncated fingerprints and ring-size overruns.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if fingerprint.is_some_and(|f| f.len() != 5) {
            return Err(invalid("fingerprint needs five bytes"));
        }
        if self.failed {
            return Err(invalid("session failed; reconnect"));
        }
        self.failed = true;
        let mut remaining = 8192 - if self.identity.spyder { 0x4c } else { 0x71 };
        let mut command = 8;
        while remaining > 0 {
            send(
                &mut self.stream,
                &self.clock,
                &[command, 0xa5, command ^ 0xa5],
            )
            .await?;
            let mut data = Vec::new();
            loop {
                let first = match read_vec(&mut self.stream, 1, Duration::from_millis(1000)).await {
                    Ok(d) => d,
                    Err(Error::Timeout) if !data.is_empty() => break,
                    Err(e) => return Err(e),
                };
                if Reader::new(&first).u8(0)? != command {
                    return Err(invalid("dive stream command"));
                }
                let length = usize::from(
                    Reader::new(&read_vec(&mut self.stream, 1, Duration::from_millis(1000)).await?)
                        .u8(0)?,
                );
                if length > 32 {
                    return Err(invalid("dive stream packet length"));
                }
                let tail =
                    read_vec(&mut self.stream, length + 1, Duration::from_millis(1000)).await?;
                let mut packet = alloc::vec![
                    command,
                    u8::try_from(length).map_err(|_| invalid("packet length"))?
                ];
                packet.extend_from_slice(&tail);
                if Xor8::of(&packet).value() != 0 {
                    return Err(invalid("dive stream XOR"));
                }
                if length == 0 {
                    self.failed = false;
                    return Ok(delivery.finish());
                }
                if data.len() + length > remaining {
                    return Err(invalid("dive stream exceeds ring"));
                }
                data.extend_from_slice(Reader::new(&tail).slice(0, length)?);
            }
            data.reverse();
            let at = if self.identity.spyder { 6 } else { 9 };
            let fp = Reader::new(&data).slice(at, 5)?.to_vec();
            remaining -= data.len();
            if fingerprint == Some(fp.as_slice())
                || delivery.push(RawDive::new(fp, data)).is_break()
            {
                break;
            }
            command = 9;
        }
        self.failed = false;
        Ok(delivery.finish())
    }
    /// Clears interface power and returns the adapter.
    /// # Errors
    /// Returns backend line-control errors.
    pub async fn close(mut self) -> Result<S> {
        self.stream.set_dtr(false).await?;
        Ok(self.stream)
    }
}
fn request(address: u16, count: u8) -> Vec<u8> {
    let [hi, lo] = address.to_be_bytes();
    let mut r = alloc::vec![5, hi, lo, count];
    r.push(Xor8::of(&r).value());
    r
}
async fn send(s: &mut impl SerialPort, c: &impl Clock, command: &[u8]) -> Result<()> {
    c.sleep(Duration::from_millis(500)).await;
    s.set_rts(true).await?;
    s.write(command).await?;
    c.sleep(Duration::from_millis(200)).await;
    s.purge().await?;
    s.set_rts(false).await
}
/// Validates echoed address/count, exact size and XOR of a memory-read reply.
/// # Errors
/// Rejects counts outside 1..32 and every mismatched framing field.
pub fn validate_read(reply: &[u8], address: u16, count: u8) -> Result<()> {
    if !(1..=32).contains(&count)
        || reply.len() != usize::from(count) + 5
        || Xor8::of(reply).value() != 0
        || Reader::new(reply).slice(0, 4)? != Reader::new(&request(address, count)).slice(0, 4)?
    {
        return Err(invalid("Vyper read reply"));
    }
    Ok(())
}
/// Parses Vyper records or explicitly selected Spyder Eon-style records.
/// # Errors
/// Returns profile, gas, date and trailer validation errors.
pub fn parse(spyder: bool, data: &[u8]) -> Result<Dive> {
    parse_legacy(data, false, spyder, !spyder)
}
