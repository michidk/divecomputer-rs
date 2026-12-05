//! Atom2 command/reply links (spec: "Framing and integrity").

use super::Model;
use alloc::{format, vec, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    transport::{ByteStream, Clock, PacketLink, PacketStream, SerialControl, SerialSettings},
};

/// Atom2 GATT service (spec: "BLE").
pub const SERVICE_UUID: &str = "cb3c4555-d670-4670-bc20-b61dbc851e9a";
/// Device-to-host notification characteristic.
pub const NOTIFY_UUID: &str = "a60b8e5c-b267-44d7-9764-837caf96489e";
/// Host-to-device characteristic; use writes with response.
pub const WRITE_UUID: &str = "6606ab42-89d5-4a00-a8ce-4eb5e1414ee0";
const TIMEOUT: Duration = Duration::from_secs(1);
const MAX_REPLY: usize = 259;

/// VTX service UUID (spec: Transport parameters / BLE, single-source evidence).
pub const VTX_SERVICE_UUID: &str = "da2b84f1-6279-48de-bdc0-afbea0226079";
/// VTX device-to-host notification characteristic.
pub const VTX_NOTIFY_UUID: &str = "18cda784-4bd3-4370-85bb-bfed91ec86af";
/// VTX host-to-device characteristic, using writes with response.
pub const VTX_WRITE_UUID: &str = "bf03260c-7205-4c25-af43-93b1c299d159";

/// Command carriage determines access control and memory-read geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Carriage {
    /// Configured serial connection.
    Serial,
    /// Sequence-indexed BLE wrapper with advertised-name access control.
    WrappedBle,
    /// VTX raw GATT byte stream, without access control or the BLE wrapper.
    VtxBle,
}

/// A complete Atom2 command/reply exchange, retaining the status and checksum bytes.
///
/// Backends use only the core transport traits. Implementations must bound replies to
/// 259 bytes, return a bare negative status immediately, and never silently truncate.
#[allow(async_fn_in_trait)]
pub trait Atom2Link {
    /// Command carriage. Custom serial adapters may use the default.
    fn carriage(&self) -> Carriage {
        Carriage::Serial
    }

    /// Sends `command` and receives one reply. `expected_len` includes status and checksum.
    ///
    /// # Errors
    /// Transport errors, timeouts, or malformed/oversized framing.
    async fn exchange(&mut self, command: &[u8], expected_len: usize) -> Result<Vec<u8>>;
    /// Discards buffered input before a retry.
    ///
    /// # Errors
    /// Transport errors.
    async fn purge(&mut self) -> Result<()>;
}

/// Atom2 over an already configured serial stream.
///
/// Configure 115200 baud, 8N1 for i770R, DTR high, pulse RTS low for 100 ms,
/// then RTS high and wait 100 ms before connecting (spec: "Serial session start").
/// Use `SerialLink::open` to perform the documented line setup, or `new` for
/// a stream already configured by the host.
#[derive(Debug)]
pub struct SerialLink<S> {
    stream: S,
}
impl<S> SerialLink<S> {
    /// Wraps a configured stream.
    pub const fn new(stream: S) -> Self {
        Self { stream }
    }
    /// Returns the stream.
    pub fn into_inner(self) -> S {
        self.stream
    }
}
impl<S: SerialControl> SerialLink<S> {
    /// Applies model-specific 8N1 settings, raises DTR, pulses RTS low for 100 ms,
    /// raises RTS, waits another 100 ms and purges the reset response.
    /// VTX, i750TC, Pro Plus X and i770R use 115200 baud; other models use 38400.
    /// No protocol command is sent until all controls succeed. The host-selected
    /// model is used only for setup; `Atom2::identify` still reads device identity.
    ///
    /// # Errors
    /// Propagates unsupported configuration/line control and transport errors.
    pub async fn open(mut stream: S, clock: &impl Clock, model: Model) -> Result<Self> {
        let baud = if matches!(model.code(), 0x4557 | 0x455a | 0x4552 | 0x4651) {
            115_200
        } else {
            38_400
        };
        stream.configure(SerialSettings::new(baud)?).await?;
        stream.set_dtr(true).await?;
        stream.set_rts(false).await?;
        clock.sleep(Duration::from_millis(100)).await;
        stream.set_rts(true).await?;
        clock.sleep(Duration::from_millis(100)).await;
        stream.purge().await?;
        Ok(Self::new(stream))
    }
}
impl<S: ByteStream> Atom2Link for SerialLink<S> {
    async fn exchange(&mut self, command: &[u8], expected_len: usize) -> Result<Vec<u8>> {
        if !(1..=MAX_REPLY).contains(&expected_len) {
            return Err(Error::Protocol("Atom2 reply length out of range".into()));
        }
        self.stream.write(command).await?;
        let mut reply = vec![0; expected_len];
        let count = self
            .stream
            .read(
                reply
                    .get_mut(..1)
                    .ok_or_else(|| Error::Protocol("Atom2 status buffer".into()))?,
                TIMEOUT,
            )
            .await?;
        if count != 1 {
            return Err(Error::Protocol("Atom2 missing status byte".into()));
        }
        if reply.first() != Some(&0x5A) {
            reply.truncate(1);
            return Ok(reply);
        }
        let mut position = 1;
        while position < expected_len {
            let remaining = reply
                .get_mut(position..)
                .ok_or_else(|| Error::Protocol("Atom2 response cursor".into()))?;
            let capacity = remaining.len();
            let count = self.stream.read(remaining, TIMEOUT).await?;
            if count == 0 || count > capacity {
                return Err(Error::Protocol("Atom2 invalid stream read count".into()));
            }
            position = position
                .checked_add(count)
                .ok_or_else(|| Error::Protocol("Atom2 response cursor overflow".into()))?;
        }
        Ok(reply)
    }
    async fn purge(&mut self) -> Result<()> {
        self.stream.purge().await
    }
}

/// Atom2 BLE wrapper, with a per-command sequence and per-message packet indices.
///
/// Enable notifications before use. Replies retain their actual size so the session
/// verifies the checksum over excess bytes before discarding them.
#[derive(Debug)]
pub struct BleLink<P> {
    link: P,
    sequence: u8,
}
impl<P> BleLink<P> {
    /// Wraps a connected packet link; the first command uses sequence zero.
    pub const fn new(link: P) -> Self {
        Self { link, sequence: 0 }
    }
    /// Returns the underlying packet link.
    pub fn into_inner(self) -> P {
        self.link
    }
}
impl<P: PacketLink> Atom2Link for BleLink<P> {
    fn carriage(&self) -> Carriage {
        Carriage::WrappedBle
    }

    async fn exchange(&mut self, command: &[u8], _expected_len: usize) -> Result<Vec<u8>> {
        if command.is_empty() || command.len() > 512 || self.link.max_packet_len() < 20 {
            return Err(Error::Protocol(
                "Atom2 BLE command length or packet capacity".into(),
            ));
        }
        let chunks = command.len().div_ceil(16);
        for (index, payload) in command.chunks(16).enumerate() {
            let index = u8::try_from(index)
                .map_err(|_| Error::Protocol("Atom2 BLE transmit index".into()))?;
            let more = usize::from(index).saturating_add(1) < chunks;
            let length = u8::try_from(payload.len())
                .map_err(|_| Error::Protocol("Atom2 BLE transmit length".into()))?;
            let mut packet = vec![
                0xCD,
                0x40 | index | if more { 0x20 } else { 0 },
                self.sequence,
                length,
            ];
            packet.extend_from_slice(payload);
            self.link.send(&packet).await?;
        }
        let mut reply = Vec::new();
        for index in 0..32u8 {
            let packet = self.link.receive(TIMEOUT).await?;
            let (&[magic, status, sequence, length], payload) = packet
                .split_first_chunk::<4>()
                .ok_or_else(|| Error::Protocol("Atom2 BLE truncated header".into()))?;
            let more = status & 0x20 != 0;
            let expected_status = 0xC0 | index | if more { 0x20 } else { 0 };
            if packet.len() > 20
                || magic != 0xCD
                || status != expected_status
                || sequence != self.sequence
                || !(1..=16).contains(&length)
            {
                return Err(Error::Protocol(format!(
                    "Atom2 BLE header at packet {index}"
                )));
            }
            let payload = payload
                .get(..usize::from(length))
                .ok_or_else(|| Error::Protocol("Atom2 BLE payload length exceeds packet".into()))?;
            if reply.len().saturating_add(payload.len()) > MAX_REPLY {
                return Err(Error::Protocol("Atom2 BLE reply exceeds 259 bytes".into()));
            }
            reply.extend_from_slice(payload);
            if !more {
                self.sequence = self.sequence.wrapping_add(1);
                return Ok(reply);
            }
        }
        Err(Error::Protocol(
            "Atom2 BLE unterminated packet chain".into(),
        ))
    }
    async fn purge(&mut self) -> Result<()> {
        self.link.purge().await
    }
}

/// VTX raw GATT carriage. Commands and replies have the serial byte layout.
/// Notifications may split or coalesce response bytes; writes are at most 20 bytes.
/// Unlike the wrapped carriage, VTX uses B1 16-byte memory reads over Bluetooth.
pub struct VtxLink<P> {
    stream: SerialLink<PacketStream<P>>,
}
impl<P: PacketLink> VtxLink<P> {
    /// Wraps a connected and subscribed VTX service.
    pub const fn new(link: P) -> Self {
        Self {
            stream: SerialLink::new(PacketStream::new(link)),
        }
    }
    /// Returns the packet link for disconnection.
    pub fn into_inner(self) -> P {
        self.stream.into_inner().into_inner()
    }
}
impl<P: PacketLink> Atom2Link for VtxLink<P> {
    fn carriage(&self) -> Carriage {
        Carriage::VtxBle
    }
    async fn exchange(&mut self, command: &[u8], expected_len: usize) -> Result<Vec<u8>> {
        self.stream.exchange(command, expected_len).await
    }
    async fn purge(&mut self) -> Result<()> {
        self.stream.purge().await
    }
}
