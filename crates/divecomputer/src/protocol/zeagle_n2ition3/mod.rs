//! Zeagle `N2iTiON3` echo-framed serial protocol.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/zeagle-n2ition3.html).
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Result,
    bytes::Reader,
    checksum::Sum8,
    dive::{Dive, RawDive},
    ring::Ring,
    transport::{SerialControl, SerialSettings, read_exact},
};
use alloc::{vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
/// Encodes the shared STX/length/payload/negated-sum/ETX format.
///
/// # Errors
/// Rejects payloads outside the u16 wire range.
pub fn encode(payload: &[u8]) -> Result<Vec<u8>> {
    let mut frame = vec![2];
    frame.extend(
        u16::try_from(payload.len())
            .map_err(|_| invalid("payload length"))?
            .to_le_bytes(),
    );
    frame.extend(payload);
    frame.push(Sum8::of(payload).negated());
    frame.push(3);
    Ok(frame)
}
/// Validates a response frame and borrows its payload.
///
/// # Errors
/// Rejects either invalid delimiter, wrong length and checksum mismatch.
pub fn decode(frame: &[u8]) -> Result<&[u8]> {
    let r = Reader::new(frame);
    let count = usize::from(r.u16_le(1)?);
    if count.saturating_add(5) != frame.len()
        || r.u8(0)? != 2
        || r.u8(count.saturating_add(4))? != 3
    {
        return Err(invalid("frame length or delimiters"));
    }
    let payload = r.slice(3, count)?;
    if Sum8::of(payload).negated() != r.u8(count.saturating_add(3))? {
        return Err(invalid("frame checksum"));
    }
    Ok(payload)
}
/// Configured serial session with strict command echo checking.
pub struct Session<S> {
    stream: S,
    ready: bool,
}
impl<S: SerialControl> Session<S> {
    /// Configures 4800 8N1, purges and sends the init exchange.
    ///
    /// # Errors
    /// Rejects malformed init/echo frames and propagates serial failures.
    pub async fn open(mut stream: S) -> Result<Self> {
        stream.configure(SerialSettings::new(4800)?).await?;
        stream.purge().await?;
        let mut session = Self {
            stream,
            ready: false,
        };
        session.exchange(&[0x41], 8).await?;
        session.ready = true;
        Ok(session)
    }
    async fn exchange(&mut self, payload: &[u8], answer_size: usize) -> Result<Vec<u8>> {
        let command = encode(payload)?;
        self.stream.write(&command).await?;
        let mut echo = vec![0; command.len()];
        read_exact(&mut self.stream, &mut echo, Duration::from_secs(1)).await?;
        if echo != command {
            return Err(invalid("command echo"));
        }
        let mut frame = vec![0; answer_size.saturating_add(5)];
        read_exact(&mut self.stream, &mut frame, Duration::from_secs(1)).await?;
        Ok(decode(&frame)?.to_vec())
    }
    /// Downloads the full 32 KiB memory and emits newest-first complete records.
    /// Cancellation stops callbacks; full memory is read before extraction.
    ///
    /// # Errors
    /// Rejects failed-session reuse, bad echoes/framing and invalid memory pointers.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if !self.ready {
            return Err(invalid("failed session"));
        }
        if fingerprint.is_some_and(|v| v.len() != 16) {
            return Err(invalid("fingerprint length"));
        }
        self.ready = false;
        let mut memory = Vec::with_capacity(32_768);
        for address in (0u16..0x8000).step_by(64) {
            let [lo, hi] = address.to_le_bytes();
            let answer = self.exchange(&[0x4d, lo, hi, 64, 0, 0, 0, 0], 65).await?;
            memory.extend(Reader::new(&answer).slice(1, 64)?);
        }
        for raw in extract(&memory, fingerprint)? {
            if delivery.push(raw).is_break() {
                break;
            }
        }
        self.ready = true;
        Ok(delivery.finish())
    }
    /// Returns the serial link; no shutdown command is documented.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.stream
    }
}
/// Extracts records from an exact 32 KiB image using the sixty-entry logbook.
///
/// # Errors
/// Rejects invalid indices, pointers, truncated records and fingerprint lengths.
pub fn extract(memory: &[u8], fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    if memory.len() != 32_768 || fingerprint.is_some_and(|v| v.len() != 16) {
        return Err(invalid("memory/fingerprint length"));
    }
    let r = Reader::new(memory);
    let newest = r.u8(0x7f3c)?;
    if newest == 0xff {
        return Ok(Vec::new());
    }
    let oldest = r.u8(0x7f3d)?;
    if newest >= 60 || oldest >= 60 {
        return Err(invalid("logbook indices"));
    }
    let ring = Ring::new(0x3fa0, 0x7ec0)?;
    let mut end = u32::from(r.u16_le(0x7f3e)?);
    if !ring.contains(end) {
        return Err(invalid("end profile pointer"));
    }
    let count = (u16::from(newest)
        .saturating_add(60)
        .saturating_sub(u16::from(oldest))
        % 60)
        .saturating_add(1);
    let mut index = newest;
    let mut total = 0u32;
    let mut output = Vec::new();
    for _ in 0..count {
        let start =
            u32::from(r.u16_le(0x7ec0usize.saturating_add(usize::from(index).saturating_mul(2)))?);
        let distance = ring.distance(start, end)?;
        let length = if distance == 0 { ring.len() } else { distance };
        total = total
            .checked_add(length)
            .ok_or_else(|| invalid("profile total overflow"))?;
        if total > ring.len() {
            break;
        }
        let (first, second) = ring.segments(start, length)?;
        let mut bytes = Vec::new();
        for segment in core::iter::once(first).chain(second) {
            let offset = usize::try_from(segment.start).map_err(|_| invalid("ring offset"))?;
            let len = usize::try_from(segment.end.saturating_sub(segment.start))
                .map_err(|_| invalid("ring length"))?;
            bytes.extend(r.slice(offset, len)?);
        }
        let mark = Reader::new(&bytes).slice(0, 16)?.to_vec();
        if fingerprint == Some(mark.as_slice()) {
            break;
        }
        output.push(RawDive::new(mark, bytes));
        end = start;
        index = if index == 0 {
            59
        } else {
            index.saturating_sub(1)
        };
    }
    Ok(output)
}
/// Parses the shared Cressi/Zeagle nibble layout with a thirty-second interval.
/// Uses minute duration and per-sample gas indices for this family.
///
/// # Errors
/// Rejects malformed decimal/calendar fields, invalid gas indices and truncated samples.
pub fn parse(data: &[u8]) -> Result<Dive> {
    crate::protocol::cressi_edy::parse_zeagle(data)
}
