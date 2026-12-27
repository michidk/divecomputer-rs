//! Mares Genius segmented object uploads and CRC-protected profile parsing.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/mares-genius.html).
#![allow(async_fn_in_trait)]
use crate::DownloadOutcome;
use crate::bytes::Reader;
use crate::download::Delivery;
use crate::error::invalid;
use crate::protocol::mares_iconhd::wire::{Mode, SessionLink};
use crate::{
    Error, Result,
    dive::RawDive,
    transport::{ByteStream, Clock, PacketLink},
};
use alloc::{vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
mod identity;
pub use identity::{BleMode, CableIdentity, CableProduct, Identity, Product};

mod parser;
pub use parser::{parse, parse_record};

/// Bounded transport exchange preserving the Mares response payload.
pub trait ObjectTransport {
    /// Maximum object data per segment.
    fn segment_size(&self) -> usize;
    /// Executes one command. Fixed transport reads `length`, variable transport may
    /// return a shorter segment or an explicit abort response.
    async fn exchange(&mut self, command: u8, payload: &[u8], length: usize) -> Result<Vec<u8>>;
}
/// Serial or transparent BLE object carriage, using the common Mares command engine.
pub struct FixedLink<S, C> {
    link: SessionLink<S, C>,
    segment: usize,
}
impl<S: ByteStream, C: Clock> FixedLink<S, C> {
    /// Serial uses 504-byte segments, BLE fixed uses 124-byte segments.
    pub const fn new(stream: S, clock: C, mode: Mode) -> Self {
        Self {
            link: SessionLink::new(stream, clock, mode),
            segment: if matches!(mode, Mode::Serial) {
                504
            } else {
                124
            },
        }
    }
    /// Returns the transport and clock for disconnection.
    pub fn into_inner(self) -> (S, C) {
        self.link.into_inner()
    }
}
impl<S: ByteStream, C: Clock> ObjectTransport for FixedLink<S, C> {
    fn segment_size(&self) -> usize {
        self.segment
    }
    async fn exchange(&mut self, command: u8, payload: &[u8], length: usize) -> Result<Vec<u8>> {
        self.link.command(command, payload, length).await
    }
}
/// Packet-preserving BLE variable carriage; notifications must remain whole packets.
pub struct VariableLink<P, C> {
    link: P,
    clock: C,
    failed: bool,
}
impl<P: PacketLink, C: Clock> VariableLink<P, C> {
    /// Wraps a connected/subscribed packet link. No UUIDs or pairing policy are guessed.
    pub const fn new(link: P, clock: C) -> Self {
        Self {
            link,
            clock,
            failed: false,
        }
    }
    /// Returns the transport and clock for disconnection.
    pub fn into_inner(self) -> (P, C) {
        (self.link, self.clock)
    }
    async fn once(&mut self, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        if self.link.max_packet_len() < 2 {
            return Err(invalid("BLE packet limit below command size"));
        }
        self.link.send(&[command, command ^ 0xa5]).await?;
        let first = self.link.receive(Duration::from_secs(3)).await?;
        if first.first() != Some(&0xaa) || first.len() > 244 {
            return Err(invalid("variable BLE lead/length"));
        }
        let reply = if payload.is_empty() {
            first
        } else {
            if first.as_slice() != [0xaa] {
                return Err(invalid("variable BLE acknowledgement"));
            }
            let size = self.link.max_packet_len().min(20);
            for chunk in payload.chunks(size) {
                self.link.send(chunk).await?;
            }
            let rest = self.link.receive(Duration::from_secs(3)).await?;
            let mut combined = first;
            combined.extend_from_slice(&rest);
            combined
        };
        if reply.len() > 244 || reply.last() != Some(&0xea) {
            return Err(invalid("variable BLE trailer/length"));
        }
        Ok(reply
            .get(1..reply.len().saturating_sub(1))
            .ok_or_else(|| invalid("variable BLE response"))?
            .to_vec())
    }
}
impl<P: PacketLink, C: Clock> ObjectTransport for VariableLink<P, C> {
    fn segment_size(&self) -> usize {
        241
    }
    async fn exchange(&mut self, command: u8, payload: &[u8], _length: usize) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("interrupted variable BLE session"));
        }
        self.failed = true;
        for attempt in 0..5 {
            let result = self.once(command, payload).await;
            if result.is_ok() {
                self.failed = false;
                return result;
            }
            if attempt == 4 || !matches!(result, Err(Error::Timeout | Error::Protocol(_))) {
                return result;
            }
            self.clock.sleep(Duration::from_secs(1)).await;
            self.link.purge().await?;
        }
        Err(invalid("variable BLE retries exhausted"))
    }
}
/// Object session; bounds allocations and poisons cancelled/failed uploads.
pub struct Session<L> {
    link: L,
    failed: bool,
    max_object: usize,
}
impl<L: ObjectTransport> Session<L> {
    /// Creates a session, bounding each object at 16 MiB. This is a host safety limit.
    pub const fn new(link: L) -> Self {
        Self {
            link,
            failed: false,
            max_object: 16 * 1024 * 1024,
        }
    }
    /// Returns the carriage for backend cleanup; there is no logout command.
    pub fn into_inner(self) -> L {
        self.link
    }
    /// Reads and returns the undecoded 140-byte version payload.
    ///
    /// # Errors
    /// Returns transport, framing and unexpected reply-length errors.
    pub async fn version(&mut self) -> Result<Vec<u8>> {
        let reply = self.link.exchange(0xc2, &[], 140).await?;
        if reply.len() != 140 {
            return Err(invalid("version length"));
        }
        Ok(reply)
    }
    /// Reads one object, validating index echoes, toggles, bounds and segment sizes.
    /// `expected` trims expedited values; pass None for a segmented variable-sized object.
    /// Missing-profile abort `0x0800_0020` returns None, including an abort in first segment.
    ///
    /// # Errors
    /// Rejects failed sessions, invalid echoes, sizes, toggles and unexpected aborts.
    pub async fn object(
        &mut self,
        index: u16,
        sub: u8,
        expected: Option<usize>,
    ) -> Result<Option<Vec<u8>>> {
        if self.failed {
            return Err(invalid("failed/interrupted object session"));
        }
        self.failed = true;
        let result = self.object_inner(index, sub, expected).await;
        if result.is_ok() {
            self.failed = false;
        }
        result
    }
    async fn object_inner(
        &mut self,
        index: u16,
        sub: u8,
        expected: Option<usize>,
    ) -> Result<Option<Vec<u8>>> {
        let [lo, hi] = index.to_le_bytes();
        let mut request = vec![0x40, lo, hi, sub];
        request.resize(16, 0);
        let init = self.link.exchange(0xbf, &request, 16).await?;
        if init.len() != 16 {
            return Err(invalid("object init length"));
        }
        Self::check_echo(&init, index, sub)?;
        let code = Reader::new(&init).u8(0)?;
        if code == 0x80 {
            return abort(&init, sub);
        }
        if code == 0x42 {
            let size =
                expected.ok_or_else(|| invalid("expedited object requires explicit size"))?;
            if size > 12 {
                return Err(invalid("expedited size exceeds inline space"));
            }
            return Ok(Some(
                init.get(4..4usize.saturating_add(size))
                    .ok_or_else(|| invalid("expedited value"))?
                    .to_vec(),
            ));
        }
        if code != 0x41 {
            return Err(invalid("object init command specifier"));
        }
        let size =
            usize::try_from(Reader::new(&init).u32_le(4)?).map_err(|_| invalid("object length"))?;
        if size > self.max_object || expected.is_some_and(|n| n != size) {
            return Err(invalid("object size limit/expected mismatch"));
        }
        let mut output = Vec::with_capacity(size);
        let mut toggle = 0u8;
        while output.len() < size {
            let count = size
                .saturating_sub(output.len())
                .min(self.link.segment_size());
            if count == 0 {
                return Err(invalid("zero segment size"));
            }
            let reply = self
                .link
                .exchange(
                    if toggle == 0 { 0xac } else { 0xfe },
                    &[],
                    count.saturating_add(1),
                )
                .await?;
            if reply.first() == Some(&0x80) {
                Self::check_echo(&reply, index, sub)?;
                return abort(&reply, sub);
            }
            let header = Reader::new(&reply).u8(0)?;
            if header >> 4 != toggle || header & 0x0e != 0 {
                return Err(invalid("segment toggle/reserved bits"));
            }
            let data = reply.get(1..).ok_or_else(|| invalid("segment data"))?;
            if data.is_empty() || data.len() > count {
                return Err(invalid("segment payload size"));
            }
            output.extend_from_slice(data);
            if header & 1 != 0 && output.len() != size {
                return Err(invalid("early segment completion"));
            }
            toggle ^= 1;
        }
        Ok(Some(output))
    }
    fn check_echo(data: &[u8], index: u16, sub: u8) -> Result<()> {
        if data.len() != 16
            || Reader::new(data).u16_le(1)? != index
            || Reader::new(data).u8(3)? != sub
        {
            return Err(invalid("object echo mismatch"));
        }
        Ok(())
    }
    /// Downloads dive headers and profiles newest first. `RawDive` stores header followed
    /// by profile; the parser identifies the header length from its recorded version.
    /// Checks cancellation before every object. Cancelled sessions must be reconnected.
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
        if fingerprint.is_some_and(|f| f.len() != 4) {
            return Err(invalid("Genius fingerprint requires four bytes"));
        }
        let count = self
            .object(0x2008, 1, Some(2))
            .await?
            .ok_or_else(|| invalid("missing dive count"))?;
        let count = Reader::new(&count).u16_le(0)?;
        if count > 1024 {
            return Err(invalid("dive count exceeds documented 1024 limit"));
        }
        for i in 0..count {
            if delivery.cancelled() {
                self.failed = true;
                return Ok(delivery.finish());
            }
            let index = 0x3000u16
                .checked_add(i)
                .ok_or_else(|| invalid("dive index"))?;
            let mut header = self
                .object(index, 2, None)
                .await?
                .ok_or_else(|| invalid("missing dive header"))?;
            let fp = Reader::new(&header).field::<4>(8)?.to_vec();
            if fingerprint == Some(fp.as_slice()) {
                break;
            }
            if delivery.cancelled() {
                self.failed = true;
                return Ok(delivery.finish());
            }
            if let Some(profile) = self.object(index, 3, None).await? {
                header.extend_from_slice(&profile);
            }
            if delivery.push(RawDive::new(fp, header)).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
}
fn abort(data: &[u8], sub: u8) -> Result<Option<Vec<u8>>> {
    if data.len() != 16 {
        return Err(invalid("abort length"));
    }
    if sub == 3 && Reader::new(data).u32_le(4)? == 0x0800_0020 {
        Ok(None)
    } else {
        Err(invalid("object upload aborted"))
    }
}

impl<S: crate::transport::SerialControl, C: Clock> FixedLink<S, C> {
    /// Configures 115200 8E1 with DTR/RTS cleared before constructing a serial carriage.
    ///
    /// # Errors
    /// Propagates unsupported serial control and transport errors.
    pub async fn open_serial(mut stream: S, clock: C) -> Result<Self> {
        crate::protocol::mares_iconhd::wire::configure_serial(&mut stream).await?;
        Ok(Self::new(stream, clock, Mode::Serial))
    }
}
