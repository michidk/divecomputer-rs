//! Halcyon Symbios handset/HUD BLE transfers and type-length dive parsing.
//! Source: <https://michidk.github.io/divecomputer-rs/spec/families/halcyon-symbios.html>.
//! The caller enables notifications and negotiates complete protocol packets.
#![forbid(unsafe_code)]
mod log;
use alloc::{format, vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    checksum::CRC_8_SMBUS,
    dive::RawDive,
    transport::{Clock, PacketLink},
};
pub use log::parse;
fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Symbios: {message}"))
}
/// Documented GATT service.
pub const SERVICE_UUID: &str = "00000001-8c3b-4f2c-a59e-8c08224f3253";
/// Device-to-host notification characteristic.
pub const NOTIFY_UUID: &str = "00000101-8c3b-4f2c-a59e-8c08224f3253";
/// Host-to-device write characteristic.
pub const WRITE_UUID: &str = "00000201-8c3b-4f2c-a59e-8c08224f3253";
/// Encodes a bare command or a payload command with CRC8 covering payload only.
/// # Errors
/// Payload exceeds 256 bytes.
pub fn encode_request(command: u8, payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() > 256 {
        return Err(invalid("request payload length"));
    }
    let mut frame = vec![command];
    if !payload.is_empty() {
        frame.extend(payload);
        frame.push(CRC_8_SMBUS.checksum(payload));
    }
    Ok(frame)
}
/// Validates a complete ACK/NAK notification and returns the ACK payload.
/// # Errors
/// Wrong command, status, size or CRC; NAK returns `Rejected` with the device's code.
pub fn decode_response(frame: &[u8], command: u8) -> Result<&[u8]> {
    let r = Reader::new(frame);
    if !(3..=259).contains(&frame.len())
        || r.u8(0)? != command | 0x80
        || CRC_8_SMBUS.checksum(r.slice(1, frame.len().saturating_sub(2))?)
            != r.u8(frame.len().saturating_sub(1))?
    {
        return Err(invalid("response command, length or CRC"));
    }
    match r.u8(1)? {
        6 => r.slice(2, frame.len().saturating_sub(3)),
        0x15 if frame.len() == 4 => Err(Error::Rejected {
            command,
            code: r.u8(2)?,
        }),
        _ => Err(invalid("response ACK/NAK status")),
    }
}
/// Device identity returned by status.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Identity {
    /// Serial number.
    pub serial: u32,
    /// 1 HUD or 7 handset.
    pub model: u8,
    /// Firmware major, minor, patch.
    pub firmware: [u8; 3],
    /// Unmodified status bytes; unknown fields are preserved.
    pub status: Vec<u8>,
}
/// Download termination reason.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum DownloadOutcome {
    /// New dives delivered or fingerprint reached.
    Complete,
    /// Caller cancelled between blocks.
    Cancelled,
    /// Consumer stopped delivery.
    Stopped,
}
/// A sequential BLE session with a caller-selected object allocation limit.
pub struct Symbios<P, C> {
    link: P,
    clock: C,
    max_object: usize,
    identity: Option<Identity>,
}
impl<P: PacketLink, C: Clock> Symbios<P, C> {
    /// Discards stale notifications. `max_object` limits logbook and dive bytes independently.
    /// # Errors
    /// Zero limit, insufficient write capacity or purge failure.
    pub async fn connect(mut link: P, clock: C, max_object: usize) -> Result<Self> {
        if max_object == 0 || link.max_packet_len() < 8 {
            return Err(invalid("object limit or link capacity"));
        }
        link.purge().await?;
        Ok(Self {
            link,
            clock,
            max_object,
            identity: None,
        })
    }
    async fn command(&mut self, command: u8, payload: &[u8]) -> Result<Vec<u8>> {
        let frame = encode_request(command, payload)?;
        if frame.len() > self.link.max_packet_len() {
            return Err(invalid("request exceeds negotiated capacity"));
        }
        self.link.send(&frame).await?;
        let reply = self.link.receive(Duration::from_secs(5)).await?;
        Ok(decode_response(&reply, command)?.to_vec())
    }
    /// Reads status and validates the known model and documented response length.
    /// # Errors
    /// Unknown model, malformed response or transport failures.
    pub async fn identify(&mut self) -> Result<Identity> {
        let status = self.command(1, &[]).await?;
        if !(20..=36).contains(&status.len()) {
            return Err(invalid("status payload length"));
        }
        let r = Reader::new(&status);
        let model = r.u8(5)?;
        if !matches!(model, 1 | 7) {
            return Err(Error::Unsupported("Symbios status model"));
        }
        let identity = Identity {
            serial: r.u32_le(0)?,
            model,
            firmware: r.field(16)?,
            status,
        };
        self.identity = Some(identity.clone());
        Ok(identity)
    }
    /// Sets local wall time using the documented six-byte payload.
    /// # Errors
    /// Year outside 2000..2255, unexpected reply payload, framing or transport errors.
    pub async fn set_time(&mut self, time: jiff::civil::DateTime) -> Result<()> {
        let year =
            u8::try_from(time.year().saturating_sub(2000)).map_err(|_| invalid("clock year"))?;
        let payload = [
            year,
            time.month().unsigned_abs(),
            time.day().unsigned_abs(),
            time.hour().unsigned_abs(),
            time.minute().unsigned_abs(),
            time.second().unsigned_abs(),
        ];
        if !self.command(7, &payload).await?.is_empty() {
            return Err(invalid("clock response payload"));
        }
        Ok(())
    }
    async fn block(&mut self, command: u8) -> Result<Vec<u8>> {
        for attempt in 0..4 {
            let result = match self.link.receive(Duration::from_secs(5)).await {
                Ok(frame) => decode_response(&frame, command).map(<[u8]>::to_vec),
                Err(error) => Err(error),
            };
            match result {
                Err(error @ (Error::Timeout | Error::Protocol(_))) if attempt < 3 => {
                    if error == Error::Timeout {
                        self.clock.sleep(Duration::from_millis(300)).await;
                        self.link.purge().await?;
                    }
                    self.link.send(&[0x15]).await?;
                }
                other => return other,
            }
        }
        Err(invalid("block retry limit"))
    }
    async fn object(
        &mut self,
        request: u8,
        block: u8,
        payload: &[u8],
        cancelled: &mut impl FnMut() -> bool,
    ) -> Result<Option<Vec<u8>>> {
        let info = self.command(request, payload).await?;
        if info.len() != 4 {
            return Err(invalid("object length payload"));
        }
        let length =
            usize::try_from(Reader::new(&info).u32_le(0)?).map_err(|_| invalid("object length"))?;
        if length > self.max_object {
            return Err(invalid("object exceeds caller limit"));
        }
        if length == 0 {
            return Ok(Some(Vec::new()));
        }
        if cancelled() {
            return Ok(None);
        }
        self.link.send(&[block]).await?;
        let mut sequence = 1u16;
        let mut data = Vec::new();
        loop {
            if cancelled() {
                return Ok(None);
            }
            let payload = self.block(block).await?;
            let r = Reader::new(&payload);
            let id = r.u16_le(0)?;
            if id & 0x7fff != sequence {
                return Err(invalid("block sequence"));
            }
            let bytes = payload.get(2..).ok_or_else(|| invalid("block bytes"))?;
            if bytes.is_empty()
                || bytes.len() > 200
                || data
                    .len()
                    .checked_add(bytes.len())
                    .is_none_or(|n| n > length)
            {
                return Err(invalid("block size exceeds object"));
            }
            data.extend(bytes);
            let last = id & 0x8000 != 0;
            if last != (data.len() == length) {
                return Err(invalid("last block flag or total length"));
            }
            self.link.send(&[6]).await?;
            if last {
                return Ok(Some(data));
            }
            sequence = sequence.wrapping_add(1) & 0x7fff;
        }
    }
    /// Downloads newest-first logs using four-byte logbook fingerprints.
    /// File-not-found NAK skips a dive; no-logbook NAK means a completed empty download.
    /// # Errors
    /// Identify first, invalid fingerprint/logbook/block framing, device or transport errors.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut cancelled: impl FnMut() -> bool,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        if self.identity.is_none() {
            return Err(invalid("identify before download"));
        }
        if fingerprint.is_some_and(|fp| fp.len() != 4) {
            return Err(invalid("fingerprint length"));
        }
        if cancelled() {
            return Ok(DownloadOutcome::Cancelled);
        }
        let logbook = match self.object(4, 8, &[], &mut cancelled).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(DownloadOutcome::Cancelled),
            Err(Error::Rejected {
                command: 4,
                code: 5,
            }) => return Ok(DownloadOutcome::Complete),
            Err(error) => return Err(error),
        };
        if logbook.len() % 32 != 0 {
            return Err(invalid("logbook entry alignment"));
        }
        for entry in logbook.chunks_exact(32).rev() {
            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            let r = Reader::new(entry);
            let fp = r.slice(20, 4)?;
            if fingerprint == Some(fp) {
                break;
            }
            let log = match self.object(5, 9, r.slice(16, 2)?, &mut cancelled).await {
                Ok(Some(bytes)) => bytes,
                Ok(None) => return Ok(DownloadOutcome::Cancelled),
                Err(Error::Rejected {
                    command: 5,
                    code: 5,
                }) => continue,
                Err(error) => return Err(error),
            };
            if cancelled() {
                return Ok(DownloadOutcome::Cancelled);
            }
            if on_dive(RawDive::new(fp.to_vec(), log)).is_break() {
                return Ok(DownloadOutcome::Stopped);
            }
        }
        Ok(DownloadOutcome::Complete)
    }
    /// Returns the BLE link for disconnection. There is no logout command.
    /// Disconnect after cancelling an active block transfer to discard its device state.
    pub fn close(self) -> P {
        self.link
    }
}
