//! Atomic Aquatics Cobalt vendor USB sessions and pure dive parsers.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/atomics-cobalt.html).
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Error, Result,
    bytes::Reader,
    checksum::Sum16,
    dive::RawDive,
    transport::{BulkTransfer, ControlRequest, ControlTransfer},
};
use alloc::{string::String, vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
mod parser;
pub use parser::{Context, parse};
/// Model reported by the version request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Original Cobalt.
    Cobalt,
    /// Cobalt 2.
    Cobalt2,
}
/// Raw version identity with firmware words preserved without interpreting their split.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Eight ASCII decimal serial digits.
    pub serial: String,
    /// Firmware word at offset 8.
    pub firmware_first: u16,
    /// Firmware word at offset 10.
    pub firmware_second: u16,
    /// Reported hardware model.
    pub model: Model,
}
/// Which short USB transfers terminate a response; host-stack behavior is disputed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShortTransfer {
    /// Any transfer shorter than 8192 bytes terminates the response.
    AnyShort,
    /// A 64-byte transfer is continued; other short transfers terminate.
    Continue64,
}
/// Selects normal dive records or the separate simulator log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Log {
    /// Physical dives, commands 09/0A.
    Dives,
    /// Simulator dives, commands 02/03.
    Simulator,
}
/// Validates the additive checksum and returns the response payload unchanged.
///
/// # Errors
/// Rejects fewer than two bytes or a mismatched little-endian sum16.
pub fn decode_response(response: &[u8]) -> Result<&[u8]> {
    let length = response
        .len()
        .checked_sub(2)
        .ok_or_else(|| invalid("response missing sum16"))?;
    let reader = Reader::new(response);
    let data = reader.slice(0, length)?;
    if Sum16::of(data).value() != reader.u16_le(length)? {
        return Err(invalid("sum16 mismatch"));
    }
    Ok(data)
}
/// Decodes the exact 16-byte version response, including its checksum.
///
/// # Errors
/// Rejects wrong size, invalid serial digits, unknown models and checksum failures.
pub fn decode_version(response: &[u8]) -> Result<Identity> {
    if response.len() != 16 {
        return Err(invalid("version response length"));
    }
    let data = decode_response(response)?;
    let reader = Reader::new(data);
    let serial = reader.slice(0, 8)?;
    if !serial.iter().all(u8::is_ascii_digit) {
        return Err(invalid("version serial digits"));
    }
    let serial = core::str::from_utf8(serial)
        .map_err(|_| invalid("serial ASCII"))?
        .into();
    let model = match reader.u16_le(12)? {
        0 => Model::Cobalt,
        2 => Model::Cobalt2,
        _ => return Err(Error::Unsupported("Cobalt version model")),
    };
    Ok(Identity {
        serial,
        firmware_first: reader.u16_le(8)?,
        firmware_second: reader.u16_le(10)?,
        model,
    })
}
/// Vendor-control plus bulk-IN session. The backend selects USB configuration/interface
/// and bulk endpoint; endpoint selection is not guessed by this protocol.
pub struct Session<T> {
    transport: T,
    short: ShortTransfer,
    failed: bool,
}
impl<T: ControlTransfer + BulkTransfer> Session<T> {
    /// Wraps USB configuration 1/interface 0 with a caller-selected short-transfer policy.
    pub const fn new(transport: T, short: ShortTransfer) -> Self {
        Self {
            transport,
            short,
            failed: false,
        }
    }
    /// Returns the transport for backend interface release and disconnection.
    pub fn into_inner(self) -> T {
        self.transport
    }
    async fn command(&mut self, command: u8) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("failed/interrupted USB session"));
        }
        self.failed = true;
        self.transport
            .control_out(
                ControlRequest::new(0x40, command, 0, 0),
                &[],
                Duration::from_secs(2),
            )
            .await?;
        let mut output = Vec::new();
        let mut buffer = vec![0; 8192];
        loop {
            let size = match self
                .transport
                .read_bulk(&mut buffer, Duration::from_secs(2))
                .await
            {
                Ok(size) => size,
                Err(Error::Timeout) => 0,
                Err(error) => return Err(error),
            };
            let data = buffer
                .get(..size)
                .ok_or_else(|| invalid("bulk transfer exceeded requested capacity"))?;
            if output.len().saturating_add(size) > 2_686_978 {
                return Err(invalid("response exceeds maximum documented log capacity"));
            }
            output.extend_from_slice(data);
            if size < 8192 && !(size == 64 && self.short == ShortTransfer::Continue64) {
                break;
            }
        }
        self.failed = false;
        Ok(output)
    }
    /// Requests and validates device identity.
    ///
    /// # Errors
    /// Propagates USB failures, corrupt replies and unsupported model IDs.
    pub async fn identify(&mut self) -> Result<Identity> {
        let response = self.command(1).await?;
        let result = decode_version(&response);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    /// Downloads newest first. Cancellation is checked before each dive request;
    /// callback break stops before requesting the next record. Every response is checked.
    ///
    /// # Errors
    /// Returns USB/checksum/length failures, invalid fingerprints, or excessive record counts.
    pub async fn download(
        &mut self,
        log: Log,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if fingerprint.is_some_and(|f| f.len() != 6) {
            return Err(invalid("fingerprint requires six bytes"));
        }
        for index in 0..16384 {
            if delivery.cancelled() {
                return Ok(delivery.finish());
            }
            let command = match (log, index == 0) {
                (Log::Dives, true) => 9,
                (Log::Dives, false) => 10,
                (Log::Simulator, true) => 2,
                (Log::Simulator, false) => 3,
            };
            let response = self.command(command).await?;
            if response.as_slice() == [255, 255] {
                return Ok(delivery.finish());
            }
            let result = Self::record(&response, fingerprint);
            let Some(record) = (match result {
                Ok(record) => record,
                Err(error) => {
                    self.failed = true;
                    return Err(error);
                }
            }) else {
                return Ok(delivery.finish());
            };
            if delivery.push(record).is_break() {
                return Ok(delivery.finish());
            }
        }
        self.failed = true;
        Err(invalid("host safety limit of 16_384 records exceeded"))
    }
    fn record(response: &[u8], fingerprint: Option<&[u8]>) -> Result<Option<RawDive>> {
        let data = decode_response(response)?;
        if data.len() < 228 {
            return Err(invalid("dive shorter than 228-byte header"));
        }
        let fp = Reader::new(data).field::<6>(20)?.to_vec();
        if fingerprint == Some(fp.as_slice()) {
            return Ok(None);
        }
        Ok(Some(RawDive::new(fp, data.to_vec())))
    }
}
