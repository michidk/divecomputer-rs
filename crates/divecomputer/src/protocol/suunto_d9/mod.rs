//! D-series, i-series and Vyper 2 serial memory downloads.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/suunto-d9.html).
// Ring arithmetic is bounded by validated 16-bit addresses and model ring sizes.
#![allow(clippy::arithmetic_side_effects)]
use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::download::Delivery;
use crate::error::invalid;
pub use crate::protocol::suunto_solution_eon::{Parity, SerialPort};
use crate::transport::read_vec;
use crate::{
    Error, Result,
    checksum::Xor8,
    dive::RawDive,
    transport::{Clock, SerialSettings},
};
use alloc::{string::String, vec::Vec};
use core::{fmt::Write, ops::ControlFlow, time::Duration};
mod parser;
pub use parser::{ParseOptions, parse, parse_with_options};
/// Cable behaviour selected explicitly; baud is explicit because autodetection can
/// conceal transport errors. D-series supports 9600 or 115200 baud; V2 uses 9600 baud.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Exact command echo, RTS low while sending.
    D9,
    /// No echo, RTS high while sending.
    V2,
}
/// Recognized model code with its documented memory and parser layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model(u8);
impl Model {
    /// Validates a documented model code.
    /// # Errors
    /// Returns unsupported for unknown device models.
    pub fn new(code: u8) -> Result<Self> {
        if matches!(code,0x0e..=0x15|0x19..=0x20) {
            Ok(Self(code))
        } else {
            Err(Error::Unsupported("Suunto D9 model"))
        }
    }
    /// Original model code.
    #[must_use]
    pub const fn code(self) -> u8 {
        self.0
    }
    pub(crate) fn group(self) -> u8 {
        match self.0 {
            0x12 => 1,
            0x15 => 2,
            0x1c => 4,
            0x19..=0x20 => 3,
            _ => 0,
        }
    }
    fn end(self) -> usize {
        if self.0 >= 0x19 { 0xebf0 } else { 0x7ffe }
    }
    fn fingerprint(self) -> usize {
        match self.group() {
            2 | 4 => 0x17,
            3 => 0x13,
            _ => 0x11,
        }
    }
}
/// Validated version and serial response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Documented model code.
    pub model: Model,
    /// Three firmware bytes as a big-endian integer.
    pub firmware: u32,
    /// Four decimal serial groups, with leading zeroes.
    pub serial: String,
}
/// Sequential half-duplex serial session. Always call `close` to clear DTR.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    link: Link,
    identity: Option<Identity>,
    failed: bool,
    baud: u32,
}
impl<S: SerialPort, C: Clock> Session<S, C> {
    /// Configures explicit speed and cable variant, powers cable, and identifies model.
    /// Conservative timing: 1000 ms settle, 680 ms V2 / 200 ms D9 before commands.
    /// # Errors
    /// Returns transport, echo, frame or unsupported model errors. Clears DTR on failure.
    pub async fn open(mut stream: S, clock: C, link: Link, baud: u32) -> Result<Self> {
        if !matches!(baud, 9600 | 115_200) || (link == Link::V2 && baud != 9600) {
            return Err(invalid("unsupported link speed"));
        }
        let result = async {
            stream.configure(SerialSettings::new(baud)?).await?;
            stream.set_dtr(true).await?;
            clock.sleep(Duration::from_millis(1000)).await;
            stream.purge().await
        }
        .await;
        if let Err(e) = result {
            let _ = stream.set_dtr(false).await;
            return Err(e);
        }
        let mut session = Self {
            stream,
            clock,
            link,
            identity: None,
            failed: false,
            baud,
        };
        let result = async {
            let version = session.exchange(0x0f, &[]).await?;
            if version.len() != 4 {
                return Err(invalid("version payload length"));
            }
            let model = Model::new(Reader::new(&version).u8(0)?)?;
            let v2 = matches!(model.code(), 0x10 | 0x11 | 0x13 | 0x14 | 0x15);
            if v2 != (link == Link::V2) || baud != if model.code() >= 0x19 { 115_200 } else { 9600 }
            {
                return Err(invalid("model/link/speed mismatch"));
            }
            let data = session
                .read_memory(if model.code() >= 0x19 { 0x24 } else { 0x23 }, 8)
                .await?;
            let mut serial = String::new();
            for n in Reader::new(&data).slice(0, 4)? {
                if *n > 99 {
                    return Err(invalid("serial decimal group"));
                }
                write!(serial, "{n:02}").map_err(|_| invalid("serial formatting"))?;
            }
            Ok(Identity {
                model,
                firmware: u32::from_be_bytes([
                    0,
                    Reader::new(&version).u8(1)?,
                    Reader::new(&version).u8(2)?,
                    Reader::new(&version).u8(3)?,
                ]),
                serial,
            })
        }
        .await;
        match result {
            Ok(identity) => {
                session.identity = Some(identity);
                Ok(session)
            }
            Err(e) => {
                let _ = session.stream.set_dtr(false).await;
                Err(e)
            }
        }
    }
    /// Identity from the validated version and serial reads.
    pub fn identity(&self) -> Option<&Identity> {
        self.identity.as_ref()
    }
    /// Reads up to the device's 16-bit address space in 120-byte packets.
    /// # Errors
    /// Returns invalid ranges, failed-session errors or framed exchange failures.
    pub async fn read_memory(&mut self, address: u16, count: usize) -> Result<Vec<u8>> {
        if usize::from(address)
            .checked_add(count)
            .is_none_or(|end| end > 65536)
        {
            return Err(invalid("memory range"));
        }
        let mut data = Vec::new();
        while data.len() < count {
            let n = (count - data.len()).min(120);
            let at = address
                .checked_add(u16::try_from(data.len()).map_err(|_| invalid("memory offset"))?)
                .ok_or_else(|| invalid("memory address overflow"))?;
            let [hi, lo] = at.to_be_bytes();
            let n = u8::try_from(n).map_err(|_| invalid("memory count"))?;
            let params = [hi, lo, n];
            let reply = self.exchange(5, &params).await?;
            if reply.len() != usize::from(n) + 3 || Reader::new(&reply).slice(0, 3)? != params {
                self.failed = true;
                return Err(invalid("read address/count echo"));
            }
            data.extend_from_slice(Reader::new(&reply).slice(3, usize::from(n))?);
        }
        Ok(data)
    }
    /// Walks linked records newest first and stops at a seven-byte fingerprint or
    /// callback break. Incomplete records are skipped and reported as an error at end.
    /// # Errors
    /// Rejects corrupt links, cycles/overlap, undersized records and transport failures.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if fingerprint.is_some_and(|f| f.len() != 7) {
            return Err(invalid("fingerprint needs seven bytes"));
        }
        let model = self
            .identity
            .as_ref()
            .ok_or_else(|| invalid("identify before download"))?
            .model;
        let header = self.read_memory(0x190, 8).await?;
        let mut walk = Walk::new(model, &header)?;
        let mut incomplete = false;
        while walk.remaining > 0 {
            let size = walk.size()?;
            let first = size.min(model.end() - walk.current);
            let mut record = self
                .read_memory(
                    u16::try_from(walk.current).map_err(|_| invalid("record address"))?,
                    first,
                )
                .await?;
            if first < size {
                record.extend_from_slice(&self.read_memory(0x19a, size - first).await?);
            }
            let complete = walk.advance(&record, size)?;
            if !complete {
                incomplete = true;
                continue;
            }
            let data = Reader::new(&record).slice(4, size - 4)?.to_vec();
            let fp = Reader::new(&data).slice(model.fingerprint(), 7)?.to_vec();
            if fingerprint == Some(fp.as_slice())
                || delivery.push(RawDive::new(fp, data)).is_break()
            {
                break;
            }
        }
        if incomplete {
            Err(invalid("incomplete dive skipped"))
        } else {
            Ok(delivery.finish())
        }
    }
    /// Clears DTR even after a failed exchange and returns the serial adapter.
    /// # Errors
    /// Returns backend line-control errors.
    pub async fn close(mut self) -> Result<S> {
        self.stream.set_dtr(false).await?;
        Ok(self.stream)
    }
    async fn exchange(&mut self, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("session failed; reconnect"));
        }
        self.failed = true;
        let n = u16::try_from(payload.len()).map_err(|_| invalid("payload length"))?;
        let mut request = alloc::vec![command];
        request.extend_from_slice(&n.to_be_bytes());
        request.extend_from_slice(payload);
        request.push(Xor8::of(&request).value());
        self.clock
            .sleep(Duration::from_millis(if self.link == Link::V2 {
                680
            } else {
                200
            }))
            .await;
        self.stream.set_rts(self.link == Link::V2).await?;
        self.stream.write(&request).await?;
        if self.link == Link::D9 {
            if read_vec(&mut self.stream, request.len(), Duration::from_millis(3000)).await?
                != request
            {
                return Err(invalid("command echo"));
            }
            self.stream.set_rts(true).await?;
        } else {
            let bits = u64::try_from(request.len()).map_err(|_| invalid("request size"))? * 10;
            self.clock
                .sleep(Duration::from_millis(
                    bits * 1000 / u64::from(self.baud) + 3,
                ))
                .await;
            self.stream.set_rts(false).await?;
        }
        let mut reply = read_vec(&mut self.stream, 3, Duration::from_millis(3000)).await?;
        let length = usize::from(u16::from_be_bytes([
            Reader::new(&reply).u8(1)?,
            Reader::new(&reply).u8(2)?,
        ]));
        if length > 123 {
            return Err(invalid("reply payload exceeds memory packet"));
        }
        reply.extend_from_slice(
            &read_vec(&mut self.stream, length + 1, Duration::from_millis(3000)).await?,
        );
        let response = validate_reply(command, &reply)?.to_vec();
        self.failed = false;
        Ok(response)
    }
}
/// Checks command, declared big-endian length and XOR; returns only payload.
/// # Errors
/// Rejects malformed packets. The ambiguous copied `00 03` read-header alternative
/// is deliberately rejected: this implementation requires payload-length framing.
pub fn validate_reply(command: u8, reply: &[u8]) -> Result<&[u8]> {
    let reply_reader = Reader::new(reply);
    let n = usize::from(u16::from_be_bytes([
        reply_reader.u8(1)?,
        reply_reader.u8(2)?,
    ]));
    if reply_reader.u8(0)? != command || n + 4 != reply.len() || Xor8::of(reply).value() != 0 {
        return Err(invalid("D9 response framing"));
    }
    reply_reader.slice(3, n)
}
struct Walk {
    model: Model,
    current: usize,
    following: usize,
    remaining: usize,
}
impl Walk {
    fn new(model: Model, h: &[u8]) -> Result<Self> {
        let h_reader = Reader::new(h);
        let current = usize::from(h_reader.u16_le(0)?);
        let count = h_reader.u16_le(2)?;
        let following = usize::from(h_reader.u16_le(4)?);
        let begin = usize::from(h_reader.u16_le(6)?);
        let size = model.end() - 0x19a;
        if !(0x19a..model.end()).contains(&current) || !(0x19a..model.end()).contains(&following) {
            return Err(invalid("ring header pointer"));
        }
        let remaining = if !(0x19a..model.end()).contains(&begin) {
            size
        } else if begin == following {
            if count == 0 { 0 } else { size }
        } else {
            (following + size - begin) % size
        };
        Ok(Self {
            model,
            current,
            following,
            remaining,
        })
    }
    fn size(&self) -> Result<usize> {
        let ring_size = self.model.end() - 0x19a;
        let n = (self.following + ring_size - self.current) % ring_size;
        let n = if n == 0 { ring_size } else { n };
        if n < 4 || n > self.remaining {
            return Err(invalid("linked record size/cycle"));
        }
        Ok(n)
    }
    fn advance(&mut self, r: &[u8], n: usize) -> Result<bool> {
        let prev = usize::from(Reader::new(r).u16_le(0)?);
        let next = usize::from(Reader::new(r).u16_le(2)?);
        if !(0x19a..self.model.end()).contains(&prev)
            || !(0x19a..self.model.end()).contains(&next)
            || (next != self.current && next != self.following)
        {
            return Err(invalid("linked record pointers"));
        }
        let complete = next != self.current;
        self.remaining -= n;
        self.following = self.current;
        self.current = prev;
        Ok(complete)
    }
}
