//! Uwatec Smart command sessions and pure dive decoding.
//!
//! See the [family specification](https://michidk.github.io/divecomputer-rs/spec/families/uwatec-smart.html).
//! Backends provide connected `IrDA` streams or BLE/HID packet links. Discovery,
//! bonding and platform device setup belong to the caller.

use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Error, Result,
    dive::RawDive,
    transport::{ByteStream, Clock, PacketLink},
};
use alloc::{format, vec::Vec};
use core::ops::ControlFlow;
use core::time::Duration;

mod parser;
mod wire;
pub use parser::{
    ClockCorrelation, GalileoSelection, LegacyTime, ParseOptions, ParsedDive, RawRecord, parse,
};
pub use wire::{Irda, PacketRoute, Packets, Serial, SerialChecksum};

/// BLE service UUID (family specification, Transport parameters / BLE).
pub const SERVICE_UUID: &str = "fdcdeaaa-295d-470e-bf15-04217b7aa0a0";
/// Host-to-device characteristic, using writes with response.
pub const WRITE_UUID: &str = "a188b7dd-debb-449a-852d-c243d46b4b1a";
/// Device-to-host notification characteristic.
pub const NOTIFY_UUID: &str = "aa0c68f0-ea9c-493d-8112-62879e72af68";

const TIMEOUT: Duration = Duration::from_secs(5);
const ARGUMENT: [u8; 4] = [0x10, 0x27, 0, 0];
const MARKER: [u8; 4] = [0xa5, 0xa5, 0x5a, 0x5a];
fn le32(bytes: &[u8], offset: usize) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| invalid("u32 offset overflow"))?;
    let data: [u8; 4] = bytes
        .get(offset..end)
        .ok_or_else(|| invalid("truncated u32"))?
        .try_into()
        .map_err(|_| invalid("u32"))?;
    Ok(u32::from_le_bytes(data))
}

/// Logical request transport. Implementations retain excess response bytes across reads.
#[allow(async_fn_in_trait)]
pub trait CommandLink {
    /// Checks whether the selected startup sequence is valid for this route.
    /// Custom routes may accept both variants; `IrDA` and BLE have fixed requirements.
    ///
    /// # Errors
    /// Rejects startup variants that contradict the selected transport.
    fn validate_handshake(&self, _handshake: Handshake) -> Result<()> {
        Ok(())
    }

    /// Purges old responses and performs route-specific startup delay if necessary.
    ///
    /// # Errors
    /// Returns backend purge failures.
    async fn prepare(&mut self, clock: &impl Clock) -> Result<()>;
    /// Sends one logical command, beginning a new response.
    ///
    /// # Errors
    /// Rejects invalid wrapping, residual responses, echo/ACK failures or backend errors.
    async fn command(&mut self, command: &[u8]) -> Result<()>;
    /// Reads exactly `length` logical response bytes, with a bounded timeout.
    ///
    /// # Errors
    /// Returns timeout, disconnection, malformed framing or checksum failures.
    async fn read(&mut self, length: usize) -> Result<Vec<u8>>;

    /// Checks that a complete logical response has no buffered payload left.
    /// Call only after all parts of the response have been read.
    ///
    /// # Errors
    /// Rejects excess payload within a received packet. Stream-only routes cannot
    /// detect bytes that have not been read from the backend.
    fn finish_response(&self) -> Result<()>;
}

/// Known model codes. Names sharing a code cannot be distinguished by identification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model(u8);
impl Model {
    /// Rejects codes without a documented layout; never guesses an Aladin layout.
    ///
    /// # Errors
    /// Returns `Unsupported` when the model code is not in the family specification.
    pub fn from_code(code: u8) -> Result<Self> {
        if matches!(code, 0x10..=0x15 | 0x17..=0x19 | 0x1c | 0x20 | 0x22 | 0x24..=0x26 | 0x28 | 0x31 | 0x32 | 0x34 | 0x42 | 0x50 | 0x51)
        {
            Ok(Self(code))
        } else {
            Err(Error::Unsupported("unknown Uwatec Smart model"))
        }
    }
    /// Byte reported by command `10`.
    #[must_use]
    pub const fn code(self) -> u8 {
        self.0
    }
}

/// Identification and raw device clock from commands `10`, `14`, `1A`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Explicit supported model.
    pub model: Model,
    /// Serial number, displayed in decimal by the device software.
    pub serial: u32,
    /// Half-second device ticks at the clock response. Correlate externally to host time.
    pub clock_ticks: u32,
}

/// Whether startup includes the `IrDA` handshake. BLE must use `Skip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handshake {
    /// `IrDA` requires this; serial/HID variant A uses it too.
    Required,
    /// BLE and serial/HID variant B skip it.
    Skip,
}

/// Strict sequential session. Any I/O or decoding error poisons it until reconnection.
pub struct Session<L> {
    link: L,
    identity: Option<Identity>,
    failed: bool,
}
impl<L: CommandLink> Session<L> {
    /// Wraps a connected route without performing I/O.
    #[must_use]
    pub const fn new(link: L) -> Self {
        Self {
            link,
            identity: None,
            failed: false,
        }
    }
    /// Purges, optionally handshakes, then identifies and reads the device clock.
    /// Clock correlation is an explicit parser input; `Clock` supplies delays only.
    ///
    /// # Errors
    /// Rejects reused or failed sessions, incompatible handshakes, unknown models,
    /// malformed responses and transport failures.
    pub async fn identify(&mut self, clock: &impl Clock, handshake: Handshake) -> Result<Identity> {
        if self.failed || self.identity.is_some() {
            return Err(invalid("identify requires a fresh session"));
        }
        let result = self.identify_inner(clock, handshake).await;
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    async fn identify_inner(
        &mut self,
        clock: &impl Clock,
        handshake: Handshake,
    ) -> Result<Identity> {
        self.link.validate_handshake(handshake)?;
        self.link.prepare(clock).await?;
        if handshake == Handshake::Required {
            for request in [&[0x1b][..], &[0x1c, 0x10, 0x27, 0, 0][..]] {
                self.link.command(request).await?;
                if self.link.read(1).await? != [1] {
                    return Err(invalid("handshake rejected"));
                }
                self.link.finish_response()?;
            }
        }
        self.link.command(&[0x10]).await?;
        let response = self.link.read(1).await?;
        self.link.finish_response()?;
        let model = Model::from_code(*response.first().ok_or_else(|| invalid("model"))?)?;
        self.link.command(&[0x14]).await?;
        let serial = le32(&self.link.read(4).await?, 0)?;
        self.link.finish_response()?;
        self.link.command(&[0x1a]).await?;
        let clock_ticks = le32(&self.link.read(4).await?, 0)?;
        self.link.finish_response()?;
        let identity = Identity {
            model,
            serial,
            clock_ticks,
        };
        self.identity = Some(identity);
        Ok(identity)
    }
    /// Downloads dives newer than the fingerprint, a little-endian `u32` of half-second
    /// ticks, newest first.
    /// Drops an exact boundary fingerprint if the device returns it. `max_bytes`
    /// bounds allocation before requesting bulk data. A zero size sends no `C4`.
    ///
    /// # Errors
    /// Requires identification. Rejects size limits, inconsistent length prefixes,
    /// malformed dive blobs and transport errors.
    pub async fn download(
        &mut self,
        max_bytes: usize,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let since = crate::download::since(fingerprint)?.unwrap_or(0);
        let delivery = Delivery::new(cancelled, on_dive);
        if self.failed || self.identity.is_none() {
            return Err(invalid(
                "identify before downloading; reconnect after failure",
            ));
        }
        let result = self.download_inner(since, max_bytes).await;
        self.failed = result.is_err();
        for dive in result? {
            if delivery.push(dive).is_break() {
                break;
            }
        }
        Ok(delivery.finish())
    }
    async fn download_inner(&mut self, since: u32, max_bytes: usize) -> Result<Vec<RawDive>> {
        let mut request = Vec::from([0xc6]);
        request.extend_from_slice(&since.to_le_bytes());
        request.extend_from_slice(&ARGUMENT);
        self.link.command(&request).await?;
        let length = le32(&self.link.read(4).await?, 0)?;
        self.link.finish_response()?;
        let size = usize::try_from(length).map_err(|_| invalid("download size"))?;
        if size > max_bytes {
            return Err(invalid("download exceeds caller limit"));
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        *request.first_mut().ok_or_else(|| invalid("request"))? = 0xc4;
        self.link.command(&request).await?;
        let total = le32(&self.link.read(4).await?, 0)?;
        if length.checked_add(4) != Some(total) {
            return Err(invalid("C4 size differs from C6"));
        }
        let blob = self.link.read(size).await?;
        self.link.finish_response()?;
        extract(&blob, since)
    }
    /// Returns the connected route. There is no documented logout command.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.link
    }
}

/// Splits a complete concatenated blob and returns newest-first raw dives.
/// Rejects bad markers, non-progressing lengths, truncation and trailing fragments.
///
/// # Errors
/// Returns a protocol error identifying malformed record boundaries.
pub fn extract(mut blob: &[u8], since: u32) -> Result<Vec<RawDive>> {
    let mut dives = Vec::new();
    while !blob.is_empty() {
        if blob.get(..4) != Some(MARKER.as_slice()) {
            return Err(invalid("dive marker"));
        }
        let size = usize::try_from(le32(blob, 4)?).map_err(|_| invalid("record size"))?;
        if size < 12 {
            return Err(invalid("dive length below common header"));
        }
        let record = blob
            .get(..size)
            .ok_or_else(|| invalid("dive exceeds blob"))?;
        let timestamp = le32(record, 8)?;
        if since == 0 || timestamp != since {
            dives.push(RawDive::new(
                timestamp.to_le_bytes().to_vec(),
                record.to_vec(),
            ));
        }
        blob = blob.get(size..).ok_or_else(|| invalid("blob remainder"))?;
    }
    dives.reverse();
    Ok(dives)
}
