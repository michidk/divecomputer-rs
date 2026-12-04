//! `DiveSystem` / Ratio sessions and pure parsers.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/divesystem-idive.html).
#![forbid(unsafe_code)]

use alloc::{format, vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    dive::RawDive,
    transport::{ByteStream, Clock, PacketLink},
};
pub mod packet;
mod parser;
pub use parser::parse;

/// BLE service UUID (family specification, Transport parameters / BLE).
pub const SERVICE_UUID: &str = "49535343-fe7d-4ae5-8fa9-9fafd205e455";
/// Host-to-device characteristic, using writes with response.
pub const WRITE_UUID: &str = "49535343-8841-43f4-a8d4-ecbe34729bb3";
/// Device-to-host notification characteristic.
pub const NOTIFY_UUID: &str = "49535343-1e4d-4bd9-ba61-23c647249616";

fn invalid(message: &str) -> Error {
    Error::Protocol(format!("iDive: {message}"))
}

/// Documented command sets. Caller selects one from the expected model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandSet {
    /// Original models 0x02..0x0b.
    IDive,
    /// Ratio and Seac models in the documented device table.
    IX3m,
}
#[derive(Clone, Copy)]
struct Layout {
    identity_command: u8,
    range_command: u8,
    header_command: u8,
    samples_command: u8,
    identity: usize,
    header: usize,
    record: usize,
    batch: usize,
    firmware_offset: usize,
    atmospheric_divisor: f64,
}
const IDIVE: Layout = Layout {
    identity_command: 0x10,
    range_command: 0x98,
    header_command: 0xa0,
    samples_command: 0xa8,
    identity: 10,
    header: 50,
    record: 42,
    batch: 1,
    firmware_offset: 46,
    atmospheric_divisor: 1000.0,
};
const IX3M: Layout = Layout {
    identity_command: 0x11,
    range_command: 0x78,
    header_command: 0x79,
    samples_command: 0x7a,
    identity: 26,
    header: 54,
    record: 54,
    batch: 1,
    firmware_offset: 42,
    atmospheric_divisor: 10000.0,
};
const APOS4: Layout = Layout {
    record: 64,
    batch: 3,
    ..IX3M
};
impl CommandSet {
    fn layout(self) -> Layout {
        match self {
            Self::IDive => IDIVE,
            Self::IX3m => IX3M,
        }
    }
}

fn model_set(model: u16) -> Result<CommandSet> {
    match model {
        0x02..=0x0b => Ok(CommandSet::IDive),
        0x21..=0x26
        | 0x31..=0x36
        | 0x40..=0x46
        | 0x50..=0x56
        | 0x60..=0x65
        | 0x70..=0x75
        | 0x80..=0x86
        | 0x90..=0x96
        | 0x100..=0x104
        | 0x1000
        | 0x1002 => Ok(CommandSet::IX3m),
        _ => Err(Error::Unsupported("iDive model not documented")),
    }
}
fn layout(model: u16, firmware: u32) -> Result<Layout> {
    let set = model_set(model)?;
    // Future major versions require factual confirmation before decoding their logs.
    match firmware / 10_000_000 {
        1..=3 => Ok(set.layout()),
        4 => Ok(if set == CommandSet::IX3m {
            APOS4
        } else {
            IDIVE
        }),
        _ => Err(Error::Unsupported(
            "iDive firmware major outside validated layout versions 1..4",
        )),
    }
}
fn field<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    data.get(offset..)
        .and_then(|b| b.first_chunk::<N>())
        .copied()
        .ok_or_else(|| invalid("truncated field"))
}

/// Device identity. Unknown identity extension bytes are retained without interpretation.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Numeric model code from the documented table.
    pub model: u16,
    /// Decimal encoded firmware version, not a semantic-version integer.
    pub firmware: u32,
    /// Device serial number.
    pub serial: u32,
    /// Uninterpreted extension bytes of the iX3M identity.
    pub extension: Vec<u8>,
}

impl Identity {
    /// Supplies identity metadata for offline parsing without transport I/O.
    /// Returns Unsupported for undocumented models or firmware major versions.
    /// Identity extension bytes are absent unless supplied by a session.
    ///
    /// # Errors
    /// Rejects unknown models and unsupported firmware layouts.
    pub fn new(model: u16, firmware: u32, serial: u32) -> Result<Self> {
        layout(model, firmware)?;
        Ok(Self {
            model,
            firmware,
            serial,
            extension: Vec::new(),
        })
    }
}

/// UART session over an already configured stream. Reconnect after any operation error.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    set: CommandSet,
    identity: Option<Identity>,
    failed: bool,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Creates a session. The caller configures 115200 8N1 or a transparent UART link.
    pub const fn new(stream: S, clock: C, set: CommandSet) -> Self {
        Self {
            stream,
            clock,
            set,
            identity: None,
            failed: false,
        }
    }
    /// Waits 300 ms, purges pending input and reads identity. Unknown models, mismatched
    /// command sets and firmware outside majors 1..4 are rejected.
    ///
    /// # Errors
    /// Rejects malformed identity, unsupported layouts and transport failures.
    pub async fn identify(&mut self) -> Result<Identity> {
        self.check()?;
        if self.identity.is_some() {
            return Err(invalid("already identified"));
        }
        self.clock.sleep(Duration::from_millis(300)).await;
        let result = self.identify_inner().await;
        self.failed = result.is_err();
        result
    }
    async fn identify_inner(&mut self) -> Result<Identity> {
        self.stream.purge().await?;
        let l = self.set.layout();
        let bytes = self
            .exchange(&[l.identity_command, 0xed], l.identity)
            .await?;
        let id = Identity {
            model: u16::from_le_bytes(field(&bytes, 0)?),
            firmware: u32::from_le_bytes(field(&bytes, 2)?),
            serial: u32::from_le_bytes(field(&bytes, 6)?),
            extension: bytes
                .get(10..)
                .ok_or_else(|| invalid("identity extension"))?
                .to_vec(),
        };
        if model_set(id.model)? != self.set {
            return Err(invalid("model and command set disagree"));
        }
        layout(id.model, id.firmware)?;
        self.identity = Some(id.clone());
        Ok(id)
    }
    fn check(&self) -> Result<()> {
        if self.failed {
            Err(invalid("failed session; reconnect required"))
        } else {
            Ok(())
        }
    }
    fn ready(&self) -> Result<Layout> {
        self.check()?;
        let id = self
            .identity
            .as_ref()
            .ok_or_else(|| invalid("identify first"))?;
        layout(id.model, id.firmware)
    }
    /// Enumerates the inclusive stored number range. NAK 0x58 means an empty logbook.
    ///
    /// # Errors
    /// Rejects inverted ranges, failed sessions and malformed replies.
    pub async fn range(&mut self) -> Result<Option<(u16, u16)>> {
        let l = self.ready()?;
        let result = self.range_inner(l).await;
        self.failed = result.is_err();
        result
    }
    async fn range_inner(&mut self, l: Layout) -> Result<Option<(u16, u16)>> {
        let bytes = match self.exchange(&[l.range_command, 0x8d], 4).await {
            Err(Error::Rejected { code: 0x58, .. }) => return Ok(None),
            other => other?,
        };
        let first = u16::from_le_bytes(field(&bytes, 0)?);
        let last = u16::from_le_bytes(field(&bytes, 2)?);
        if first > last {
            return Err(invalid("reversed dive number range"));
        }
        Ok(Some((first, last)))
    }
    /// Downloads newest first. Stops before samples on a matching four-byte timestamp
    /// fingerprint, or before the next header when the callback breaks. Unreadable
    /// headers (NAK 0x5f) are skipped. APOS4 padding records are discarded.
    ///
    /// # Errors
    /// Returns failed-session, framing, record-count and transport errors.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        let l = self.ready()?;
        if fingerprint.is_some_and(|f| f.len() != 4) {
            return Err(invalid("fingerprint requires four bytes"));
        }
        let result = self.download_inner(l, fingerprint, &mut on_dive).await;
        self.failed = result.is_err();
        result
    }
    async fn download_inner(
        &mut self,
        l: Layout,
        fingerprint: Option<&[u8]>,
        on_dive: &mut impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        let Some((first, last)) = self.range_inner(l).await? else {
            return Ok(());
        };
        for number in (first..=last).rev() {
            let [lo, hi] = number.to_le_bytes();
            let mut data = match self.exchange(&[l.header_command, lo, hi], l.header).await {
                Err(Error::Rejected { code: 0x5f, .. }) => continue,
                other => other?,
            };
            let fp = field::<4>(&data, 7)?.to_vec();
            if fingerprint == Some(fp.as_slice()) {
                break;
            }
            let count = usize::from(u16::from_le_bytes(field(&data, 1)?));
            for index in (0..count).step_by(l.batch) {
                let request_index = u16::try_from(index.saturating_add(1))
                    .map_err(|_| invalid("sample index overflow"))?;
                let [lo, hi] = request_index.to_le_bytes();
                let samples = self
                    .exchange(
                        &[l.samples_command, lo, hi],
                        l.batch.saturating_mul(l.record),
                    )
                    .await?;
                let keep = count
                    .saturating_sub(index)
                    .min(l.batch)
                    .saturating_mul(l.record);
                data.extend_from_slice(samples.get(..keep).ok_or_else(|| invalid("sample batch"))?);
            }
            if on_dive(RawDive::new(fp, data)).is_break() {
                break;
            }
        }
        Ok(())
    }
    /// Sets UTC seconds since 2008-01-01, with zone table indices 0..41.
    /// `None` preserves travel zone. Retries the documented old six-byte form on
    /// NAK 0x20/0x30. Requires an identified iX3M device.
    ///
    /// # Errors
    /// Rejects invalid zone settings, failed sessions and transport errors.
    pub async fn set_clock(&mut self, seconds: u32, home: u8, travel: Option<u8>) -> Result<()> {
        self.ready()?;
        if self.set != CommandSet::IX3m {
            return Err(Error::Unsupported("iDive set clock"));
        }
        if home > 41 || travel.is_some_and(|v| v > 41) {
            return Err(invalid("zone index outside 0..41"));
        }
        let mut request = vec![0x13];
        request.extend_from_slice(&seconds.to_le_bytes());
        request.extend_from_slice(&[home, travel.unwrap_or(0xff)]);
        let result = match self.exchange(&request, 0).await {
            Err(Error::Rejected {
                code: 0x20 | 0x30, ..
            }) => {
                request.pop();
                self.exchange(&request, 0).await
            }
            other => other,
        };
        self.failed = result.is_err();
        result.map(|_| ())
    }
    /// Returns transport and clock. There is no shutdown command.
    pub fn close(self) -> (S, C) {
        (self.stream, self.clock)
    }
    async fn exchange(&mut self, request: &[u8], size: usize) -> Result<Vec<u8>> {
        let command = *request.first().ok_or_else(|| invalid("missing command"))?;
        let frame = packet::encode(request)?;
        for attempt in 0..=9 {
            self.stream.write(&frame).await?;
            let (result, retry) = match self.receive().await {
                Ok(bytes) => match packet::decode(&bytes) {
                    Ok(payload) => {
                        let result = packet::reply(payload, command, size).map(<[u8]>::to_vec);
                        let retry = matches!(result, Err(Error::Rejected { code: 0x60, .. }));
                        (result, retry)
                    }
                    Err(packet::FrameError::Checksum) => (Err(invalid("CRC mismatch")), true),
                    Err(_) => return Err(invalid("malformed frame")),
                },
                Err(Error::Timeout) => (Err(Error::Timeout), true),
                Err(error) => (Err(error), false),
            };
            if !retry || attempt == 9 {
                return result;
            }
            self.clock.sleep(Duration::from_millis(100)).await;
            self.stream.purge().await?;
        }
        Err(invalid("retry exhaustion"))
    }
    async fn receive(&mut self) -> Result<Vec<u8>> {
        let mut frame = Vec::new();
        // Bound resynchronization even when a noisy stream never times out.
        for _ in 0..1024 {
            let byte = self.read_byte().await?;
            if byte == 0x55 {
                frame.push(byte);
                break;
            }
        }
        if frame.is_empty() {
            return Err(invalid("start byte not found within 1024 bytes"));
        }
        let length = self.read_byte().await?;
        if length < 2 {
            return Err(invalid("reply payload shorter than two bytes"));
        }
        frame.push(length);
        for _ in 0..usize::from(length).saturating_add(2) {
            frame.push(self.read_byte().await?);
        }
        Ok(frame)
    }
    async fn read_byte(&mut self) -> Result<u8> {
        let mut byte = [0];
        match self
            .stream
            .read(&mut byte, Duration::from_millis(1000))
            .await?
        {
            0 => Err(Error::Disconnected),
            1 => Ok(u8::from_le_bytes(byte)),
            _ => Err(invalid("impossible stream read length")),
        }
    }
}

/// Adapts transparent UART packets to the byte stream without losing coalesced frames.
/// Outgoing frames are split to at most 20 bytes and the negotiated packet limit.
pub struct UartLink<P> {
    link: P,
    pending: Vec<u8>,
    offset: usize,
}
impl<P: PacketLink> UartLink<P> {
    /// Wraps an already connected and subscribed packet link.
    pub const fn new(link: P) -> Self {
        Self {
            link,
            pending: Vec::new(),
            offset: 0,
        }
    }
    /// Returns the underlying link for disconnection.
    pub fn into_inner(self) -> P {
        self.link
    }
}
impl<P: PacketLink> ByteStream for UartLink<P> {
    async fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        if buf.is_empty() {
            return Err(invalid("empty stream read buffer"));
        }
        if self.offset == self.pending.len() {
            self.pending = self.link.receive(timeout).await?;
            self.offset = 0;
        }
        let remaining = self
            .pending
            .get(self.offset..)
            .ok_or_else(|| invalid("UART buffer offset"))?;
        if remaining.is_empty() {
            return Err(invalid("empty UART notification"));
        }
        let n = remaining.len().min(buf.len());
        let source = remaining
            .get(..n)
            .ok_or_else(|| invalid("UART source range"))?;
        buf.get_mut(..n)
            .ok_or_else(|| invalid("UART destination range"))?
            .copy_from_slice(source);
        self.offset = self.offset.saturating_add(n);
        Ok(n)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let size = self.link.max_packet_len().min(20);
        if size == 0 {
            return Err(invalid("zero UART MTU"));
        }
        for chunk in data.chunks(size) {
            self.link.send(chunk).await?;
        }
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        self.offset = 0;
        self.link.purge().await
    }
}
