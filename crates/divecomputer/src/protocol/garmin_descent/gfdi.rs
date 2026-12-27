use super::{Reader, Result};
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{checksum::CRC_16_ARC, cobs, dive::RawDive, transport::PacketLink};
use alloc::vec::Vec;
use core::{ops::ControlFlow, time::Duration};
/// Encodes a GFDI message with CRC, COBS and leading/trailing zero delimiters.
///
/// # Errors
/// Rejects messages longer than the wire's 16-bit length.
pub fn encode_message(kind: u16, payload: &[u8]) -> Result<Vec<u8>> {
    let length =
        u16::try_from(payload.len().saturating_add(6)).map_err(|_| invalid("GFDI message size"))?;
    let mut bytes = length.to_le_bytes().to_vec();
    bytes.extend(kind.to_le_bytes());
    bytes.extend(payload);
    bytes.extend(CRC_16_ARC.checksum(&bytes).to_le_bytes());
    let mut wire = alloc::vec![0];
    wire.extend(cobs::encode(&bytes));
    wire.push(0);
    Ok(wire)
}
/// Decodes a COBS payload without delimiters and validates GFDI length/CRC.
/// Compact message identifiers are expanded to their full 5000-based value.
///
/// # Errors
/// Rejects malformed COBS, CRC, length or a decoded message over `maximum`.
pub fn decode_message(encoded: &[u8], maximum: usize) -> Result<(u16, Vec<u8>)> {
    let (kind, data) = decode_wire_message(encoded, maximum)?;
    Ok((message_kind(kind), data))
}
fn message_kind(kind: u16) -> u16 {
    if kind & 0x8000 != 0 {
        5000u16.saturating_add(kind & 255)
    } else {
        kind
    }
}
fn decode_wire_message(encoded: &[u8], maximum: usize) -> Result<(u16, Vec<u8>)> {
    let bytes = cobs::decode(encoded, maximum)?;
    let r = Reader::new(&bytes);
    if bytes.len() < 6
        || usize::from(r.u16_le(0)?) != bytes.len()
        || CRC_16_ARC.checksum(&bytes) != 0
    {
        return Err(invalid("GFDI length or CRC"));
    }
    let kind = r.u16_le(2)?;
    Ok((kind, r.slice(4, bytes.len().saturating_sub(6))?.to_vec()))
}
/// Bonded GFDI V0/V1 stream, including streams carried by registered multi-link links.
/// Authentication and compressed transfers are unsupported.
pub struct Session<P> {
    link: P,
    pending: Vec<u8>,
    frame_limit: usize,
    file_limit: usize,
    message_budget: usize,
    ready: bool,
}
impl<P: PacketLink> Session<P> {
    /// Performs the documented phone-role handshake. Limits bound every frame, file and
    /// number of unsolicited messages consumed while waiting for each response.
    ///
    /// # Errors
    /// Rejects unsupported authentication, malformed identity/configuration and link errors.
    pub async fn connect(
        link: P,
        frame_limit: usize,
        file_limit: usize,
        message_budget: usize,
    ) -> Result<Self> {
        if frame_limit < 64 || file_limit == 0 || message_budget == 0 {
            return Err(invalid("GFDI limits"));
        }
        let mut session = Self {
            link,
            pending: Vec::new(),
            frame_limit,
            file_limit,
            message_budget,
            ready: false,
        };
        let mut identity = false;
        let mut configuration = false;
        for _ in 0..message_budget {
            let (kind, data) = session.receive().await?;
            match message_kind(kind) {
                5024 => {
                    validate_identity(&data)?;
                    let mut host = 112u16.to_le_bytes().to_vec();
                    host.extend(u16::MAX.to_le_bytes());
                    host.extend(12345u32.to_le_bytes());
                    host.extend(4050u16.to_le_bytes());
                    host.extend(16384u16.to_le_bytes());
                    for text in [b"divecomputer-rs".as_slice(), b"OpenDiving", b"Rust"] {
                        host.push(u8::try_from(text.len()).map_err(|_| invalid("host identity"))?);
                        host.extend(text);
                    }
                    host.push(1);
                    session.ack(kind, &host).await?;
                    identity = true;
                }
                5050 => {
                    let r = Reader::new(&data);
                    if data.len() != usize::from(r.u8(0)?).saturating_add(1) {
                        return Err(invalid("GFDI configuration size"));
                    }
                    session.ack(kind, &[]).await?;
                    configuration = true;
                }
                _ => session.unsolicited(kind, &data).await?,
            }
            if identity && configuration {
                break;
            }
        }
        if !identity || !configuration {
            return Err(invalid("GFDI handshake budget"));
        }
        session
            .send(
                5050,
                &[10, 0xf9, 0xff, 0xdf, 0xff, 0xff, 0xff, 0xfe, 0xcc, 0xdf, 1],
            )
            .await?;
        session.send(5031, &[]).await?;
        session.send(5030, &[0, 1, 0]).await?;
        session.send(5007, &[3]).await?;
        session.ready = true;
        Ok(session)
    }
    async fn send(&mut self, kind: u16, data: &[u8]) -> Result<()> {
        let bytes = encode_message(kind, data)?;
        let size = self.link.max_packet_len();
        if size == 0 {
            return Err(invalid("GFDI zero MTU"));
        }
        for chunk in bytes.chunks(size) {
            self.link.send(chunk).await?;
        }
        Ok(())
    }
    async fn ack(&mut self, kind: u16, tail: &[u8]) -> Result<()> {
        let mut data = message_kind(kind).to_le_bytes().to_vec();
        data.push(0);
        data.extend(tail);
        // Compact responses echo the request sequence in the high byte.
        let response = if kind & 0x8000 != 0 {
            kind & 0xff00
        } else {
            5000
        };
        self.send(response, &data).await
    }
    async fn receive(&mut self) -> Result<(u16, Vec<u8>)> {
        let mut encoded = Vec::new();
        let mut empty = 0usize;
        loop {
            if self.pending.is_empty() {
                self.pending = self.link.receive(Duration::from_secs(3)).await?;
                if self.pending.is_empty() {
                    return Err(invalid("empty GFDI notification"));
                }
            }
            let packet = core::mem::take(&mut self.pending);
            for (index, byte) in packet.iter().copied().enumerate() {
                if byte == 0 {
                    if encoded.is_empty() {
                        empty = empty.saturating_add(1);
                        if empty > 512 {
                            return Err(invalid("GFDI delimiter noise"));
                        }
                        continue;
                    }
                    self.pending = packet
                        .get(index.saturating_add(1)..)
                        .ok_or_else(|| invalid("GFDI notification tail"))?
                        .to_vec();
                    return decode_wire_message(&encoded, self.frame_limit);
                }
                encoded.push(byte);
                if encoded.len()
                    > self
                        .frame_limit
                        .saturating_add(self.frame_limit / 254)
                        .saturating_add(1)
                {
                    return Err(invalid("GFDI encoded limit"));
                }
            }
        }
    }
    async fn unsolicited(&mut self, kind: u16, data: &[u8]) -> Result<()> {
        match message_kind(kind) {
            5000 => {
                if Reader::new(data).u8(2)? != 0 {
                    return Err(invalid("GFDI rejected host message"));
                }
                Ok(())
            }
            5036 | 5042 | 5014 | 5050 | 5031 => self.ack(kind, &[]).await,
            5043 | 5044 => {
                let request = Reader::new(data).slice(0, 2)?;
                let mut tail = request.to_vec();
                tail.extend([0; 6]);
                self.ack(kind, &tail).await
            }
            5101..=5112 => Err(crate::Error::Unsupported(
                "GFDI authentication is undocumented",
            )),
            _ => Err(invalid("unsupported unsolicited GFDI message")),
        }
    }
    async fn file(&mut self, index: u16) -> Result<Vec<u8>> {
        let mut request = index.to_le_bytes().to_vec();
        request.extend(0u32.to_le_bytes());
        request.extend([1, 0, 0]);
        request.extend(0u32.to_le_bytes());
        self.send(5002, &request).await?;
        let mut size = None;
        for _ in 0..self.message_budget {
            let (kind, data) = self.receive().await?;
            if message_kind(kind) == 5000 && Reader::new(&data).u16_le(0)? == 5002 {
                let r = Reader::new(&data);
                if data.len() != 8 || r.u8(2)? != 0 || r.u8(3)? != 0 {
                    return Err(invalid("GFDI download rejected"));
                }
                size =
                    Some(usize::try_from(r.u32_le(4)?).map_err(|_| invalid("GFDI file length"))?);
                break;
            }
            self.unsolicited(kind, &data).await?;
        }
        let size = size.ok_or_else(|| invalid("GFDI response budget"))?;
        if size > self.file_limit {
            return Err(invalid("GFDI file byte limit"));
        }
        let mut output = Vec::with_capacity(size);
        let mut digest = CRC_16_ARC.digest();
        let mut unrelated = 0usize;
        while output.len() < size {
            let (kind, data) = self.receive().await?;
            if message_kind(kind) != 5004 {
                unrelated = unrelated.saturating_add(1);
                if unrelated > self.message_budget {
                    return Err(invalid("GFDI unsolicited budget"));
                }
                self.unsolicited(kind, &data).await?;
                continue;
            }
            unrelated = 0;
            let r = Reader::new(&data);
            let offset = usize::try_from(r.u32_le(3)?).map_err(|_| invalid("GFDI data offset"))?;
            let bytes = r.slice(7, data.len().saturating_sub(7))?;
            if offset != output.len()
                || bytes.is_empty()
                || output.len().saturating_add(bytes.len()) > size
            {
                return Err(invalid("GFDI chunk offset or size"));
            }
            digest.update(bytes);
            if digest.clone().finalize() != r.u16_le(1)? {
                return Err(invalid("GFDI running file CRC"));
            }
            output.extend(bytes);
            let mut ack = alloc::vec![0];
            ack.extend(
                u32::try_from(output.len())
                    .map_err(|_| invalid("GFDI file offset"))?
                    .to_le_bytes(),
            );
            self.ack(kind, &ack).await?;
        }
        Ok(output)
    }
    /// Downloads activity files from the directory, validates each FIT file and emits dives.
    /// Fingerprints are four-byte UTC FIT start timestamps. All directory entries are read.
    ///
    /// # Errors
    /// Rejects failed-session reuse, directory/file limits, malformed transfer and FIT data.
    pub async fn download(
        &mut self,
        maximum_files: usize,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let since = crate::download::since(fingerprint)?;
        let delivery = Delivery::new(cancelled, on_dive);
        if !self.ready {
            return Err(invalid("failed GFDI session"));
        }
        self.ready = false;
        let directory = self.file(0).await?;
        if directory.len() % 16 != 0 {
            return Err(invalid("GFDI directory size"));
        }
        let mut entries = Vec::new();
        let mut indices = alloc::collections::BTreeSet::new();
        for bytes in directory.chunks_exact(16) {
            let r = Reader::new(bytes);
            let index = r.u16_le(0)?;
            if index != 0 && r.u8(2)? == 128 && r.u8(3)? == 4 {
                let time = r.u32_le(12)?;
                if !indices.insert(index) || entries.len() >= maximum_files {
                    return Err(invalid("GFDI duplicate index or file count"));
                }
                if usize::try_from(r.u32_le(8)?).map_err(|_| invalid("directory file size"))?
                    > self.file_limit
                {
                    return Err(invalid("directory file size limit"));
                }
                entries.push((time, index));
            }
        }
        entries.sort_by_key(|entry| core::cmp::Reverse(entry.0));
        for (_, index) in entries {
            let bytes = self.file(index).await?;
            if let Some(time) = super::log::inspect(&bytes)? {
                if since.is_none_or(|known| time > known)
                    && delivery
                        .push(RawDive::new(time.to_le_bytes().to_vec(), bytes))
                        .is_break()
                {
                    break;
                }
            }
        }
        self.ready = true;
        Ok(delivery.finish())
    }
    /// Returns the transport. GFDI has no documented dive-specific logout.
    #[must_use]
    pub fn into_inner(self) -> P {
        self.link
    }
}
fn validate_identity(data: &[u8]) -> Result<()> {
    let r = Reader::new(data);
    r.slice(0, 12)?;
    let mut offset = 12usize;
    for _ in 0..3 {
        let length = usize::from(r.u8(offset)?);
        offset = offset.saturating_add(1);
        r.slice(offset, length)?;
        offset = offset.saturating_add(length);
    }
    if data.len() != offset
        && data.len() != offset.saturating_add(1)
        && data.len() != offset.saturating_add(13)
    {
        return Err(invalid("GFDI device identity"));
    }
    Ok(())
}
