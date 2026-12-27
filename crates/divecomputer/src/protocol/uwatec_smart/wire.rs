use super::{
    ByteStream, Clock, CommandLink, Duration, Error, Handshake, PacketLink, Result, TIMEOUT, Vec,
    le32,
};
use crate::error::invalid;

async fn exact(stream: &mut impl ByteStream, length: usize) -> Result<Vec<u8>> {
    let mut data = alloc::vec![0; length];
    let mut offset = 0usize;
    while offset < length {
        let remaining = data
            .get_mut(offset..)
            .ok_or_else(|| invalid("read offset"))?;
        let available = remaining.len();
        let count = stream.read(remaining, TIMEOUT).await?;
        if count == 0 {
            return Err(Error::Disconnected);
        }
        if count > available {
            return Err(invalid("impossible stream read length"));
        }
        offset = offset
            .checked_add(count)
            .ok_or_else(|| invalid("read overflow"))?;
    }
    Ok(data)
}

/// Raw logical bytes over an already connected `IrDA` `TinyTP` byte stream.
pub struct Irda<S>(
    /// Connected `TinyTP` stream supplied by the backend.
    pub S,
);
impl<S: ByteStream> CommandLink for Irda<S> {
    fn finish_response(&self) -> Result<()> {
        Ok(())
    }
    fn validate_handshake(&self, handshake: Handshake) -> Result<()> {
        if handshake == Handshake::Required {
            Ok(())
        } else {
            Err(invalid("IrDA requires the two-stage handshake"))
        }
    }

    async fn prepare(&mut self, _clock: &impl Clock) -> Result<()> {
        self.0.purge().await
    }
    async fn command(&mut self, command: &[u8]) -> Result<()> {
        self.0.write(command).await
    }
    async fn read(&mut self, length: usize) -> Result<Vec<u8>> {
        exact(&mut self.0, length).await
    }
}

/// Packet wrapping, distinct from raw `IrDA` and echoed serial framing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketRoute {
    /// ATT notifications have an opaque header, not a trustworthy length.
    Ble,
    /// 32-byte OUT and 64-byte IN reports, without a report ID.
    Hid,
}
/// BLE or HID logical-byte adapter. Excess bytes survive `read` boundaries.
pub struct Packets<P> {
    link: P,
    route: PacketRoute,
    pending: Vec<u8>,
}
impl<P> Packets<P> {
    /// Caller establishes bonding, notification subscription and HID report-ID handling.
    #[must_use]
    pub const fn new(link: P, route: PacketRoute) -> Self {
        Self {
            link,
            route,
            pending: Vec::new(),
        }
    }
    /// Returns the backend.
    #[must_use]
    pub fn into_inner(self) -> P {
        self.link
    }
}
impl<P: PacketLink> CommandLink for Packets<P> {
    fn finish_response(&self) -> Result<()> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(invalid("unsolicited trailing response bytes"))
        }
    }
    fn validate_handshake(&self, handshake: Handshake) -> Result<()> {
        if self.route == PacketRoute::Ble && handshake != Handshake::Skip {
            Err(invalid("BLE must skip the IrDA handshake"))
        } else {
            Ok(())
        }
    }

    async fn prepare(&mut self, clock: &impl Clock) -> Result<()> {
        self.pending.clear();
        self.link.purge().await?;
        if self.route == PacketRoute::Ble {
            clock.sleep(Duration::from_millis(800)).await;
        }
        Ok(())
    }
    async fn command(&mut self, command: &[u8]) -> Result<()> {
        if !self.pending.is_empty() {
            return Err(invalid("unsolicited trailing response bytes"));
        }
        let max = if self.route == PacketRoute::Ble {
            19
        } else {
            31
        };
        if command.is_empty() || command.len() > max {
            return Err(invalid("logical command length"));
        }
        let mut packet = Vec::new();
        packet.push(u8::try_from(command.len()).map_err(|_| invalid("command length"))?);
        packet.extend_from_slice(command);
        if self.route == PacketRoute::Hid {
            packet.resize(32, 0);
        }
        if packet.len() > self.link.max_packet_len() {
            return Err(invalid("backend packet capacity"));
        }
        self.link.send(&packet).await
    }
    async fn read(&mut self, length: usize) -> Result<Vec<u8>> {
        let mut result = Vec::new();
        while result.len() < length {
            if self.pending.is_empty() {
                let packet = self.link.receive(TIMEOUT).await?;
                let header = *packet.first().ok_or_else(|| invalid("empty packet"))?;
                let payload = match self.route {
                    PacketRoute::Ble => {
                        if packet.len() > 20 {
                            return Err(invalid("BLE notification exceeds 20 bytes"));
                        }
                        packet.get(1..).ok_or_else(|| invalid("BLE payload"))?
                    }
                    PacketRoute::Hid => {
                        if packet.len() != 64 || header > 63 {
                            return Err(invalid("HID report length"));
                        }
                        packet
                            .get(1..1usize.saturating_add(usize::from(header)))
                            .ok_or_else(|| invalid("HID payload"))?
                    }
                };
                if payload.is_empty() {
                    return Err(invalid("empty response payload"));
                }
                self.pending.extend_from_slice(payload);
            }
            let remaining = length
                .checked_sub(result.len())
                .ok_or_else(|| invalid("response length"))?;
            let count = remaining.min(self.pending.len());
            result.extend(self.pending.drain(..count));
        }
        Ok(result)
    }
}

/// Explicit serial receive checksum coverage for the first response packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SerialChecksum {
    /// XOR length, command and payload only.
    PacketOnly,
    /// Include the preceding constant ACK `11` in the first packet checksum.
    IncludeAck,
    /// Accept either documented first-packet variant.
    Either,
}
/// Infrared cradle serial framing. Caller configures 57600 baud, 8N1, no flow control.
pub struct Serial<S> {
    stream: S,
    checksum: SerialChecksum,
    command: u8,
    first: bool,
    pending: Vec<u8>,
}
impl<S> Serial<S> {
    /// Wraps a configured `CP210x` byte stream without I/O.
    #[must_use]
    pub const fn new(stream: S, checksum: SerialChecksum) -> Self {
        Self {
            stream,
            checksum,
            command: 0,
            first: true,
            pending: Vec::new(),
        }
    }
    /// Returns the backend.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.stream
    }
}
impl<S: ByteStream> CommandLink for Serial<S> {
    fn finish_response(&self) -> Result<()> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(invalid("serial trailing payload"))
        }
    }
    async fn prepare(&mut self, _clock: &impl Clock) -> Result<()> {
        self.pending.clear();
        self.stream.purge().await
    }
    async fn command(&mut self, command: &[u8]) -> Result<()> {
        if !self.pending.is_empty() {
            return Err(invalid("serial trailing payload"));
        }
        self.command = *command
            .first()
            .ok_or_else(|| invalid("empty serial command"))?;
        let size = u32::try_from(command.len()).map_err(|_| invalid("serial command length"))?;
        let mut frame = Vec::from([0xff, 0xff, 0xff, 0xa6, 0x59, 0xbd, 0xc2]);
        frame.extend_from_slice(&size.to_le_bytes());
        frame.extend_from_slice(command);
        let checksum = frame
            .get(7..)
            .ok_or_else(|| invalid("serial frame"))?
            .iter()
            .fold(0, |a, b| a ^ b);
        frame.push(checksum);
        self.stream.write(&frame).await?;
        if exact(&mut self.stream, frame.len()).await? != frame {
            return Err(invalid("serial echo mismatch"));
        }
        if exact(&mut self.stream, 1).await? != [0x11] {
            return Err(invalid("serial ACK"));
        }
        self.first = true;
        Ok(())
    }
    async fn read(&mut self, length: usize) -> Result<Vec<u8>> {
        let mut result = Vec::new();
        while result.len() < length {
            if self.pending.is_empty() {
                let prefix = exact(&mut self.stream, 4).await?;
                let size =
                    usize::try_from(le32(&prefix, 0)?).map_err(|_| invalid("serial size"))?;
                if !(2..=65536).contains(&size) {
                    return Err(invalid("serial packet size"));
                }
                let mut body = exact(
                    &mut self.stream,
                    size.checked_add(1)
                        .ok_or_else(|| invalid("serial size overflow"))?,
                )
                .await?;
                let received = body.pop().ok_or_else(|| invalid("serial checksum"))?;
                let sum = prefix.iter().chain(body.iter()).fold(0u8, |a, b| a ^ b);
                let with_ack = self.first && received == (sum ^ 0x11);
                let valid = match self.checksum {
                    SerialChecksum::IncludeAck if self.first => with_ack,
                    SerialChecksum::PacketOnly | SerialChecksum::IncludeAck => received == sum,
                    SerialChecksum::Either => received == sum || with_ack,
                };
                if !valid {
                    return Err(invalid("serial checksum mismatch"));
                }
                if body.first() != Some(&self.command) {
                    return Err(invalid("serial response command"));
                }
                self.pending
                    .extend_from_slice(body.get(1..).ok_or_else(|| invalid("serial payload"))?);
                self.first = false;
            }
            let count = length
                .checked_sub(result.len())
                .ok_or_else(|| invalid("serial remaining"))?
                .min(self.pending.len());
            result.extend(self.pending.drain(..count));
        }
        Ok(result)
    }
}
