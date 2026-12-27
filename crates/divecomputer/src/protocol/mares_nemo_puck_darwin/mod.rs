//! Mares Nemo, Puck and Darwin ASCII/push sessions and pure memory parsers.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/mares-nemo-puck-darwin.html).
use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::download::Delivery;
use crate::error::invalid;
use crate::protocol::mares_iconhd::wire::linear_ring;
use crate::{
    Error, Result,
    checksum::Sum8,
    dive::RawDive,
    transport::{ByteStream, Clock, read_exact},
};
use alloc::{vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
mod parser;
pub use parser::parse;

/// Wire protocol and host-selected Darwin geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Variant {
    /// Nemo unsolicited 16 KiB transfer.
    Nemo,
    /// Puck/Nemo Wide ASCII reads.
    Puck,
    /// Darwin/M1/M2, 52-byte headers.
    Darwin,
    /// Darwin Air/Airlab, 60-byte headers.
    DarwinAir,
}
impl Variant {
    fn darwin(self) -> bool {
        matches!(self, Self::Darwin | Self::DarwinAir)
    }
}
/// Context required to decode a memory dump or dive record.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Context {
    /// Transfer and logbook variant.
    pub variant: Variant,
    /// N/P byte at memory offset 1; unused for Darwin.
    pub model: u8,
}
impl Context {
    /// Selects a known protocol; unknown N/P models use the spec's fallback geometry.
    #[must_use]
    pub const fn new(variant: Variant, model: u8) -> Self {
        Self { variant, model }
    }
    fn geometry(self) -> (usize, usize, usize) {
        match self.variant {
            Variant::Darwin => (0x4000, 0xb30, 0x4000),
            Variant::DarwinAir => (0x4000, 0xcc0, 0x3fff),
            _ => match self.model {
                4 | 19 => (0x8000, 0x70, 0x8000),
                18 => (0x4000, 0x70, 0x800),
                0 | 1 | 17 => (0x4000, 0x70, 0x3400),
                _ => (
                    0x4000,
                    0x70,
                    if self.variant == Variant::Nemo {
                        0x3400
                    } else {
                        0x4000
                    },
                ),
            },
        }
    }
    fn freedive(self) -> u8 {
        if matches!(self.model, 1 | 4 | 7 | 19) {
            3
        } else {
            2
        }
    }
}
fn append_hex(output: &mut Vec<u8>, value: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    if let (Some(a), Some(b)) = (
        HEX.get(usize::from(value >> 4)),
        HEX.get(usize::from(value & 15)),
    ) {
        output.extend_from_slice(&[*a, *b]);
    }
}
fn hex(value: u8) -> Result<u8> {
    match value {
        b'0'..=b'9' => Ok(value.saturating_sub(b'0')),
        b'A'..=b'F' => Ok(value.saturating_sub(b'A').saturating_add(10)),
        _ => Err(invalid("invalid uppercase ASCII hex")),
    }
}
/// Encodes the documented ASCII sum8 read command. Count is restricted to 1..32.
///
/// # Errors
/// Rejects read counts outside 1..32.
pub fn read_command(address: u16, count: u8) -> Result<Vec<u8>> {
    if !(1..=32).contains(&count) {
        return Err(invalid("read count outside 1..32"));
    }
    let mut output = vec![b'<'];
    let [lo, hi] = address.to_le_bytes();
    for b in [0x51, lo, hi, count] {
        append_hex(&mut output, b);
    }
    let cs = Sum8::of(output.get(1..).ok_or_else(|| invalid("command digits"))?).value();
    append_hex(&mut output, cs);
    output.push(b'>');
    Ok(output)
}
/// Validates framing, exact size, uppercase hex digits and checksum over ASCII digits.
///
/// # Errors
/// Rejects invalid framing, hex digits, lengths and checksum.
pub fn decode_response(frame: &[u8], count: usize) -> Result<Vec<u8>> {
    if count == 0
        || count > 32
        || frame.len() != count.saturating_mul(2).saturating_add(4)
        || frame.first() != Some(&b'<')
        || frame.last() != Some(&b'>')
    {
        return Err(invalid("ASCII response framing/length"));
    }
    let end = count.saturating_mul(2).saturating_add(1);
    let digits = frame.get(1..end).ok_or_else(|| invalid("ASCII digits"))?;
    let cs = hex(Reader::new(frame).u8(end)?)?.saturating_mul(16)
        | hex(Reader::new(frame).u8(end.saturating_add(1))?)?;
    if Sum8::of(digits).value() != cs {
        return Err(invalid("ASCII checksum mismatch"));
    }
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            Ok(hex(Reader::new(pair).u8(0)?)?.saturating_mul(16) | hex(Reader::new(pair).u8(1)?)?)
        })
        .collect()
}
/// Validates both redundant Nemo copies; disagreement between two valid copies is corruption.
///
/// # Errors
/// Rejects invalid copy checksums and conflicting redundant copies.
pub fn decode_push(packet: &[u8]) -> Result<[u8; 32]> {
    if packet.len() != 66 {
        return Err(invalid("push packet requires 66 bytes"));
    }
    let a = Reader::new(packet).field::<32>(0)?;
    let b = Reader::new(packet).field::<32>(33)?;
    let good_a = Sum8::of(&a).value() == Reader::new(packet).u8(32)?;
    let good_b = Sum8::of(&b).value() == Reader::new(packet).u8(65)?;
    match (good_a, good_b) {
        (true, true) if a != b => Err(invalid("valid redundant copies disagree")),
        (true, _) => Ok(a),
        (_, true) => Ok(b),
        _ => Err(invalid("both pushed checksums invalid")),
    }
}
/// Already-configured stream session (N/D 9600 8N1, P 38400 8N1).
pub struct Session<S, C> {
    stream: S,
    clock: C,
    variant: Variant,
    failed: bool,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Takes a configured stream; N/D require DTR/RTS set, P cleared.
    pub const fn new(stream: S, clock: C, variant: Variant) -> Self {
        Self {
            stream,
            clock,
            variant,
            failed: false,
        }
    }
    async fn read(&mut self, buf: &mut [u8]) -> Result<()> {
        read_exact(&mut self.stream, buf, Duration::from_secs(1)).await
    }
    async fn block(&mut self, address: u16, count: u8) -> Result<Vec<u8>> {
        let request = read_command(address, count)?;
        for attempt in 0..5 {
            if self.variant.darwin() {
                self.clock.sleep(Duration::from_millis(50)).await;
            }
            self.stream.write(&request).await?;
            let result = self.response(&request, usize::from(count)).await;
            if result.is_ok()
                || !matches!(result, Err(Error::Timeout | Error::Protocol(_)))
                || attempt == 4
            {
                return result;
            }
            self.clock.sleep(Duration::from_millis(100)).await;
            self.stream.purge().await?;
        }
        Err(invalid("ASCII retries exhausted"))
    }
    async fn response(&mut self, command: &[u8], count: usize) -> Result<Vec<u8>> {
        if self.variant.darwin() {
            let mut echo = [0; 12];
            self.read(&mut echo).await?;
            if echo.as_slice() != command {
                return Err(invalid("Darwin command echo mismatch"));
            }
        }
        let mut response = vec![0; count.saturating_mul(2).saturating_add(4)];
        self.read(&mut response).await?;
        decode_response(&response, count)
    }
    /// Downloads a complete image. The cancellation callback runs before each block;
    /// breaking returns None and leaves the stream poisoned until close/reconnect.
    ///
    /// # Errors
    /// Returns transport errors, invalid framing or failed-session errors.
    pub async fn dump(
        &mut self,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Option<(Context, Vec<u8>)>> {
        if self.failed {
            return Err(invalid("failed/interrupted session"));
        }
        self.failed = true;
        if self.variant.darwin() {
            self.clock.sleep(Duration::from_millis(100)).await;
        }
        self.stream.purge().await?;
        let result = if self.variant == Variant::Nemo {
            let mut count = 0usize;
            // Bound noise as well as the total preamble wait; a host can retry later.
            for _ in 0..65536 {
                if cancelled() {
                    return Ok(None);
                }
                let mut b = [0];
                self.read(&mut b).await?;
                if b == [0xee] {
                    count = count.saturating_add(1);
                } else {
                    count = 0;
                }
                if count == 20 {
                    break;
                }
            }
            if count != 20 {
                return Err(invalid("Nemo preamble missing"));
            }
            let mut image = Vec::with_capacity(0x4000);
            for _ in 0..512 {
                if cancelled() {
                    return Ok(None);
                }
                let mut packet = [0; 66];
                self.read(&mut packet).await?;
                image.extend_from_slice(&decode_push(&packet)?);
            }
            let context = Context::new(self.variant, Reader::new(&image).u8(1)?);
            Ok(Some((context, image)))
        } else {
            if cancelled() {
                return Ok(None);
            }
            let mut image = self.block(0, 32).await?;
            let context = Context::new(self.variant, Reader::new(&image).u8(1)?);
            let size = context.geometry().0;
            for address in (32..size).step_by(32) {
                if cancelled() {
                    return Ok(None);
                }
                image.extend_from_slice(
                    &self
                        .block(u16::try_from(address).map_err(|_| invalid("address"))?, 32)
                        .await?,
                );
            }
            Ok(Some((context, image)))
        };
        if result.is_ok() {
            self.failed = false;
        }
        result
    }
    /// Downloads and extracts newest first. Callback breaks stop before the next record.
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
        if let Some((context, image)) = self.dump(|| delivery.cancelled()).await? {
            for dive in extract(&image, context, fingerprint)? {
                if delivery.push(dive).is_break() {
                    break;
                }
            }
        }
        Ok(delivery.finish())
    }
    /// Returns transport and clock for backend cleanup; these variants have no logout.
    pub fn into_inner(self) -> (S, C) {
        (self.stream, self.clock)
    }
}
/// Walks the memory ring backwards and returns validated raw records newest first.
/// Darwin uses the documented 0x8a cursor; alternate per-slot pointers remain undecoded.
///
/// # Errors
/// Rejects invalid memory sizes, pointers, fingerprints and record lengths.
pub fn extract(image: &[u8], context: Context, fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    let (size, begin, end) = context.geometry();
    if image.len() != size {
        return Err(invalid("memory size"));
    }
    let fp_size = if context.variant.darwin() { 6 } else { 5 };
    if fingerprint.is_some_and(|f| f.len() != fp_size) {
        return Err(invalid("fingerprint size"));
    }
    let cursor = if context.variant.darwin() {
        usize::from(u16::from_be_bytes(Reader::new(image).field(0x8a)?))
    } else {
        usize::from(Reader::new(image).u16_le(0x6b)?)
    };
    let ring = linear_ring(image, begin, end, cursor)?;
    let pos = ring.len();
    let mut output = Vec::new();
    if context.variant.darwin() {
        extract_darwin(image, context, fingerprint, &ring, pos, &mut output)?;
    } else {
        extract_np(image, context, fingerprint, &ring, pos, &mut output)?;
    }
    Ok(output)
}
fn trailer(data: &[u8], model: u8) -> usize {
    if data.ends_with(&[0xaa, 0xbb, 0xcc]) {
        if model == 19 { 7 } else { 12 }
    } else {
        0
    }
}

impl<S: crate::transport::SerialControl, C: Clock> Session<S, C> {
    /// Configures serial framing and modem control for the selected legacy variant.
    ///
    /// # Errors
    /// Propagates unsupported serial control and transport failures.
    pub async fn open_serial(mut stream: S, clock: C, variant: Variant) -> Result<Self> {
        stream
            .configure(crate::transport::SerialSettings::new(
                if variant == Variant::Puck {
                    38_400
                } else {
                    9_600
                },
            )?)
            .await?;
        let high = variant != Variant::Puck;
        stream.set_dtr(high).await?;
        stream.set_rts(high).await?;
        if variant.darwin() {
            clock.sleep(Duration::from_millis(100)).await;
        }
        stream.purge().await?;
        Ok(Self::new(stream, clock, variant))
    }
}

fn extract_darwin(
    image: &[u8],
    context: Context,
    fingerprint: Option<&[u8]>,
    ring: &[u8],
    mut pos: usize,
    output: &mut Vec<RawDive>,
) -> Result<()> {
    let newest = usize::from(Reader::new(image).u8(0x8c)?);
    if newest >= 50 {
        return Err(invalid("Darwin newest slot"));
    }
    let entry_size = if context.variant == Variant::DarwinAir {
        60usize
    } else {
        52
    };
    let sample_size = if context.variant == Variant::DarwinAir {
        3usize
    } else {
        2
    };
    for i in 0usize..50 {
        let slot = newest.saturating_add(50).saturating_sub(i) % 50;
        let start = 0x100usize.saturating_add(slot.saturating_mul(entry_size));
        let entry = image
            .get(start..start.saturating_add(entry_size))
            .ok_or_else(|| invalid("logbook entry"))?;
        let n = u16::from_be_bytes(Reader::new(entry).field(6)?);
        if n == u16::MAX {
            break;
        }
        let length = usize::from(n).saturating_mul(sample_size);
        if length > pos {
            break;
        }
        let fp = Reader::new(entry).field::<6>(0)?.to_vec();
        if fingerprint == Some(fp.as_slice()) {
            break;
        }
        let mut record = entry.to_vec();
        record.extend_from_slice(
            ring.get(pos.saturating_sub(length)..pos)
                .ok_or_else(|| invalid("Darwin profile"))?,
        );
        output.push(RawDive::new(fp, record));
        pos = pos.saturating_sub(length);
    }
    Ok(())
}

fn extract_np(
    image: &[u8],
    context: Context,
    fingerprint: Option<&[u8]>,
    ring: &[u8],
    mut pos: usize,
    output: &mut Vec<RawDive>,
) -> Result<()> {
    let ring_reader = Reader::new(ring);
    let (size, _, end) = context.geometry();
    let mut freedive_seen = false;
    while pos >= 3 {
        let tail = ring.get(..pos).ok_or_else(|| invalid("ring tail"))?;
        let trailer = trailer(tail, context.model);
        let q = pos.saturating_sub(trailer);
        if q < 3 {
            break;
        }
        let mode = ring_reader.u8(q.saturating_sub(1))?;
        if mode == 255 {
            break;
        }
        let free = mode == context.freedive();
        let n = usize::from(ring_reader.u16_le(q.saturating_sub(3))?);
        let header = if free { 28usize } else { 53 };
        let sample = if free {
            6usize
        } else if trailer == 7 {
            3
        } else if trailer == 12 {
            5
        } else {
            2
        };
        let length = 2usize
            .saturating_add(header)
            .saturating_add(trailer)
            .saturating_add(n.saturating_mul(sample));
        if length > pos {
            break;
        }
        let start = pos.saturating_sub(length);
        let fp = ring_reader.field::<5>(q.saturating_sub(8))?.to_vec();
        if fingerprint == Some(fp.as_slice()) {
            break;
        }
        let mut record = ring
            .get(start..pos)
            .ok_or_else(|| invalid("record range"))?
            .to_vec();
        if usize::from(Reader::new(&record).u16_le(0)?) != length {
            return Err(invalid("N/P length prefix mismatch"));
        }
        if free && n != 0 && !freedive_seen && matches!(context.model, 0 | 17 | 18) {
            let profile = image
                .get(end..size)
                .ok_or_else(|| invalid("freedive area"))?;
            let mut zeros = 0usize;
            let mut used = 0usize;
            for chunk in profile.as_chunks::<2>().0 {
                used = used.saturating_add(2);
                if *chunk == [0, 0] {
                    zeros = zeros.saturating_add(1);
                }
                if zeros == n {
                    break;
                }
            }
            if zeros != n {
                return Err(invalid("freedive profile terminators"));
            }
            record.extend_from_slice(
                profile
                    .get(..used)
                    .ok_or_else(|| invalid("freedive profile size"))?,
            );
            freedive_seen = true;
        }
        output.push(RawDive::new(fp, record));
        pos = start;
    }
    Ok(())
}
