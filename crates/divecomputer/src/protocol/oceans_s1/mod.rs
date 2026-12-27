//! Oceans S1 text commands and 512-byte XMODEM-CRC transfers.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/oceans-s1.html).
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Result, bytes::Reader, checksum::CRC_16_XMODEM, dive::RawDive,
    transport::UnacknowledgedPacketLink,
};
use alloc::{
    collections::VecDeque,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::{ops::ControlFlow, time::Duration};
mod log;
pub use log::{extract, parse};
const TIMEOUT: Duration = Duration::from_secs(4);
/// S1 UART service, from the vendor-app transport described in the specification.
pub const SERVICE_UUID: &str = "6e400001-b5a3-f393-e0a9-e50e24dcca9e";
/// Host command and XMODEM control output characteristic.
pub const WRITE_UUID: &str = "6e400002-b5a3-f393-e0a9-e50e24dcca9e";
/// Device command replies and XMODEM notifications.
pub const NOTIFY_UUID: &str = "6e400003-b5a3-f393-e0a9-e50e24dcca9e";
/// Packet session using acknowledged commands and unacknowledged bulk controls.
/// Hosts must configure ordinary `PacketLink::send` to use writes with response.
pub struct Session<P> {
    link: P,
    pending: VecDeque<u8>,
    ready: bool,
    max_bytes: usize,
}
impl<P: UnacknowledgedPacketLink> Session<P> {
    /// Purges the packet link and sets a positive bulk-transfer byte limit.
    ///
    /// # Errors
    /// Rejects limits below one 512-byte block and propagates purge failures.
    pub async fn connect(mut link: P, max_bytes: usize) -> Result<Self> {
        if max_bytes < 512 {
            return Err(invalid("bulk limit below one block"));
        }
        link.purge().await?;
        Ok(Self {
            link,
            pending: VecDeque::new(),
            ready: true,
            max_bytes,
        })
    }
    async fn bytes(&mut self, count: usize) -> Result<Vec<u8>> {
        while self.pending.len() < count {
            let packet = self.link.receive(TIMEOUT).await?;
            if packet.is_empty() || packet.len() > 517 {
                return Err(invalid("notification length"));
            }
            self.pending.extend(packet);
        }
        Ok(self.pending.drain(..count).collect())
    }
    async fn response(&mut self, command: &str, args: &str) -> Result<String> {
        if !self.pending.is_empty() {
            return Err(invalid("unconsumed transfer bytes"));
        }
        let request = if args.is_empty() {
            format!("{command}\n")
        } else {
            format!("{command} {args}\n")
        };
        let chunk_size = self.link.max_packet_len();
        if chunk_size == 0 {
            return Err(invalid("zero characteristic write size"));
        }
        for chunk in request.as_bytes().chunks(chunk_size) {
            self.link.send(chunk).await?;
        }
        let mut line = Vec::new();
        loop {
            if line.len() == 256 {
                return Err(invalid("command response exceeds 256 bytes"));
            }
            let byte = self.bytes(1).await?;
            let byte = Reader::new(&byte).u8(0)?;
            line.push(byte);
            if byte == b'\n' {
                break;
            }
        }
        let text = core::str::from_utf8(&line)
            .map_err(|_| invalid("non-UTF8 response"))?
            .trim_end_matches(['\r', '\n']);
        let prefix = format!("{command}>");
        let suffix = text
            .strip_prefix(&prefix)
            .ok_or_else(|| invalid("command response echo"))?;
        Ok(suffix.to_string())
    }
    async fn bulk(&mut self, command: &str, args: &str) -> Result<Vec<u8>> {
        if self.response(command, args).await? != "xmr" {
            return Err(invalid("expected bulk announcement"));
        }
        self.link.send_without_response(&[0x43]).await?;
        let mut output = Vec::new();
        let mut sequence = 1u8;
        loop {
            let marker = self.bytes(1).await?;
            let first = Reader::new(&marker).u8(0)?;
            if first == 4 {
                self.link.send_without_response(&[6]).await?;
                if !self.pending.is_empty() {
                    return Err(invalid("bytes after EOT"));
                }
                return Ok(output);
            }
            if first != 1 {
                return Err(invalid("XMODEM start marker"));
            }
            let block = self.bytes(516).await?;
            let r = Reader::new(&block);
            if r.u8(0)? != sequence || r.u8(1)? != !sequence {
                return Err(invalid("XMODEM block sequence"));
            }
            let payload = r.slice(2, 512)?;
            if CRC_16_XMODEM.checksum(payload) != r.u16_be(514)? {
                return Err(invalid("XMODEM block CRC"));
            }
            if output
                .len()
                .checked_add(512)
                .is_none_or(|length| length > self.max_bytes)
            {
                return Err(invalid("bulk byte limit"));
            }
            output.extend(payload);
            sequence = sequence.wrapping_add(1);
            self.link.send_without_response(&[6]).await?;
        }
    }
    /// Reads the firmware string without interpreting the undocumented hexadecimal field.
    ///
    /// # Errors
    /// Malformed replies poison the session; reconnect after a failure.
    pub async fn version(&mut self) -> Result<String> {
        self.ensure_ready()?;
        self.ready = false;
        let response = self.response("version", "").await?;
        let version = response
            .strip_prefix("ok")
            .filter(|v| v.is_empty() || v.starts_with(' '))
            .ok_or_else(|| invalid("version response"))?
            .trim_start()
            .to_string();
        self.ready = true;
        Ok(version)
    }
    fn ensure_ready(&self) -> Result<()> {
        if self.ready {
            Ok(())
        } else {
            Err(invalid("failed session"))
        }
    }
    /// Downloads records in descending dive-number order with timestamp fingerprints.
    /// Each profile must match the requested list number and timestamp.
    ///
    /// # Errors
    /// Rejects invalid fingerprints, corrupt blocks, unsupported text and byte-limit
    /// violations. Errors poison the session. UUIDs/padding are not guessed.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        self.ensure_ready()?;
        let known = match fingerprint {
            Some(bytes) if bytes.len() == 8 => {
                Some(u64::from_be_bytes(Reader::new(bytes).field(0)?))
            }
            Some(_) => return Err(invalid("fingerprint length")),
            None => None,
        };
        self.ready = false;
        let list = self.bulk("dllist", "").await?;
        let mut entries = extract(&list)?
            .iter()
            .map(|raw| log::summary(raw.data()))
            .collect::<Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| core::cmp::Reverse(entry.0));
        for (number, timestamp) in entries {
            if known.is_some_and(|value| timestamp <= value) {
                continue;
            }
            let end = number
                .checked_add(1)
                .ok_or_else(|| invalid("dive number overflow"))?;
            let data = self.bulk("dlget", &format!("{number} {end}")).await?;
            let mut records = extract(&data)?;
            if records.len() != 1 {
                return Err(invalid("single dive response count"));
            }
            let record = records
                .pop()
                .ok_or_else(|| invalid("missing dive response"))?;
            if log::summary(record.data())? != (number, timestamp) {
                return Err(invalid("dive/list identity mismatch"));
            }
            if delivery.push(record).is_break() {
                break;
            }
        }
        self.ready = true;
        Ok(delivery.finish())
    }
    /// Returns the link. The protocol defines no logout command.
    #[must_use]
    pub fn into_inner(self) -> P {
        self.link
    }
}
