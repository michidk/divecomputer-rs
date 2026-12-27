//! Divesoft Freedom/Liberty BLE fragments and DLF logs.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/divesoft-freedom.html).
use crate::DownloadOutcome;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Result, bytes::Reader, checksum::CRC_16_IBM_SDLC, dive::RawDive, transport::PacketLink,
};
use alloc::{format, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
mod log;
pub use log::{PointTail, parse};
/// Encodes one host fragment, including byte stuffing and delimiters.
///
/// # Errors
/// Rejects fragments over 256 payload bytes or sequence/index values over 15.
pub fn encode(sequence: u8, index: u8, last: bool, kind: u16, payload: &[u8]) -> Result<Vec<u8>> {
    if sequence > 15 || index > 15 || payload.len() > 256 {
        return Err(invalid("fragment arguments"));
    }
    let mut bytes = alloc::vec![(index << 4) | sequence, if last { 0xc0 } else { 0x80 }];
    bytes.extend(kind.to_le_bytes());
    bytes.extend(
        u16::try_from(payload.len())
            .map_err(|_| invalid("payload length"))?
            .to_le_bytes(),
    );
    bytes.extend(payload);
    bytes.extend(CRC_16_IBM_SDLC.checksum(&bytes).to_le_bytes());
    let mut wire = alloc::vec![0x7e];
    for byte in bytes {
        if matches!(byte, 0x7e | 0x7d) {
            wire.extend([0x7d, byte ^ 0x20]);
        } else {
            wire.push(byte);
        }
    }
    wire.push(0x7e);
    Ok(wire)
}
/// Connected session with host-selected response and record-count limits.
pub struct Session<P> {
    link: P,
    sequence: u8,
    pending: Vec<u8>,
    limit: usize,
    ready: bool,
}
impl<P: PacketLink> Session<P> {
    /// Connects using the established 0/1 negotiation values and ordinary DLF replies.
    /// A returned value of 1 is accepted without inventing a compression codec.
    ///
    /// # Errors
    /// Rejects non-ASCII client names, unknown negotiation values, malformed frames and link errors.
    pub async fn connect(link: P, client: &str, limit: usize) -> Result<Self> {
        if !client.is_ascii() || client.len() > 254 || limit < 36 {
            return Err(invalid("client or response limit"));
        }
        let mut session = Self {
            link,
            sequence: 0,
            pending: Vec::new(),
            limit,
            ready: false,
        };
        let mut request = alloc::vec![1, 0];
        request.extend(client.as_bytes());
        let (kind, data) = session.exchange(2, &request).await?;
        if kind != 3 || data.len() != 36 || Reader::new(&data).u16_le(0)? > 1 {
            return Err(invalid("connected layout or compression"));
        }
        session.ready = true;
        Ok(session)
    }
    async fn frame(&mut self) -> Result<Vec<u8>> {
        let mut frame = Vec::new();
        let mut started = false;
        let mut escaped = false;
        let mut noise = 0usize;
        loop {
            if self.pending.is_empty() {
                self.pending = self.link.receive(Duration::from_secs(3)).await?;
                if self.pending.is_empty() {
                    return Err(invalid("empty notification"));
                }
            }
            let packet = core::mem::take(&mut self.pending);
            for (offset, byte) in packet.iter().copied().enumerate() {
                if byte == 0x7e {
                    if escaped {
                        return Err(invalid("delimiter during escape"));
                    }
                    if started && !frame.is_empty() {
                        self.pending = packet
                            .get(offset.saturating_add(1)..)
                            .ok_or_else(|| invalid("notification tail"))?
                            .to_vec();
                        return Ok(frame);
                    }
                    noise = noise.saturating_add(1);
                    if noise > 512 {
                        return Err(invalid("empty delimiter budget"));
                    }
                    started = true;
                    continue;
                }
                if !started {
                    noise = noise.saturating_add(1);
                    if noise > 512 {
                        return Err(invalid("preamble noise"));
                    }
                    continue;
                }
                if escaped {
                    if byte == 0x7d {
                        return Err(invalid("double escape"));
                    }
                    frame.push(byte ^ 0x20);
                    escaped = false;
                } else if byte == 0x7d {
                    escaped = true;
                } else {
                    frame.push(byte);
                }
                if frame.len() > 264 {
                    return Err(invalid("fragment size"));
                }
            }
        }
    }
    async fn exchange(&mut self, kind: u16, payload: &[u8]) -> Result<(u16, Vec<u8>)> {
        self.sequence = self.sequence.wrapping_add(1) & 15;
        let wire = encode(self.sequence, 0, true, kind, payload)?;
        let chunk = self.link.max_packet_len().min(244);
        if chunk == 0 {
            return Err(invalid("zero MTU"));
        }
        for bytes in wire.chunks(chunk) {
            self.link.send(bytes).await?;
        }
        let mut output = Vec::new();
        let mut expected_kind = None;
        for index in 0usize.. {
            let frame = self.frame().await?;
            let r = Reader::new(&frame);
            let length = usize::from(r.u16_le(4)?);
            let flags = r.u8(1)?;
            let response = r.u16_le(2)?;
            let fragment = u8::try_from(index % 16).map_err(|_| invalid("fragment index"))?;
            if r.u8(0)? != ((fragment << 4) | self.sequence)
                || !matches!(flags, 0 | 0x40)
                || length > 256
                || frame.len() != length.saturating_add(8)
                || expected_kind.is_some_and(|value| value != response)
            {
                return Err(invalid("fragment sequence, flags or size"));
            }
            if CRC_16_IBM_SDLC.checksum(r.slice(0, length.saturating_add(6))?)
                != r.u16_le(length.saturating_add(6))?
            {
                return Err(invalid("fragment CRC"));
            }
            if output.len().saturating_add(length) > self.limit || (length == 0 && flags == 0) {
                return Err(invalid("response size or empty continuation"));
            }
            output.extend(r.slice(6, length)?);
            expected_kind = Some(response);
            if flags == 0x40 {
                return Ok((response, output));
            }
        }
        Err(invalid("fragment index exhausted"))
    }
    /// Returns the exact validated 26-byte version payload.
    ///
    /// # Errors
    /// Rejects failed-session reuse, unexpected response types and wrong lengths.
    pub async fn version(&mut self) -> Result<Vec<u8>> {
        if !self.ready {
            return Err(invalid("failed session"));
        }
        self.ready = false;
        let (kind, data) = self.exchange(4, &[]).await?;
        if kind != 5 || data.len() != 26 {
            return Err(invalid("version layout"));
        }
        self.ready = true;
        Ok(data)
    }
    /// Lists and downloads newest-first records, stopping at an opaque 20-byte fingerprint.
    /// Each downloaded header must exactly equal the checked list header.
    ///
    /// # Errors
    /// Rejects pagination cycles, count/byte limits, malformed headers and replies.
    pub async fn download(
        &mut self,
        maximum_records: usize,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let fingerprint = crate::download::fingerprint::<20>(fingerprint)?;
        let delivery = Delivery::new(cancelled, on_dive);
        if !self.ready {
            return Err(invalid("failed session"));
        }
        self.ready = false;
        let mut start = u32::MAX;
        let mut records = Vec::new();
        let mut handles = alloc::collections::BTreeSet::new();
        'pages: loop {
            let mut request = start.to_le_bytes().to_vec();
            request.extend([1, 100]);
            let (kind, data) = self.exchange(66, &request).await?;
            let size = match kind {
                67 => 56,
                71 => 88,
                _ => return Err(invalid("list response type")),
            };
            if data.len().checked_rem(size) != Some(0)
                || data.len().checked_div(size).is_none_or(|count| count > 100)
            {
                return Err(invalid("list record geometry"));
            }
            for record in data.chunks_exact(size) {
                let r = Reader::new(record);
                let handle = r.u32_le(0)?;
                let mark = r.field::<20>(4)?;
                if fingerprint == Some(mark) {
                    break 'pages;
                }
                if !handles.insert(handle) || records.len() >= maximum_records {
                    return Err(invalid("list cycle or record limit"));
                }
                let header = r.slice(24, size.saturating_sub(24))?.to_vec();
                let (width, count) = log::header(&header)?;
                let length = width
                    .checked_add(
                        count
                            .checked_mul(16)
                            .ok_or_else(|| invalid("record size"))?,
                    )
                    .ok_or_else(|| invalid("record size"))?;
                if length > self.limit {
                    return Err(invalid("dive byte limit"));
                }
                records.push((handle, mark, header, length));
                start = handle;
            }
            if data
                .len()
                .checked_div(size)
                .is_some_and(|count| count < 100)
            {
                break;
            }
        }
        for (handle, mark, header, length) in records {
            let mut request = handle.to_le_bytes().to_vec();
            request.extend(0u32.to_le_bytes());
            request.extend(
                u32::try_from(length)
                    .map_err(|_| invalid("dive size"))?
                    .to_le_bytes(),
            );
            let (kind, data) = self.exchange(64, &request).await?;
            if kind != 65
                || data.len() != length
                || data.get(..header.len()) != Some(header.as_slice())
            {
                return Err(invalid("download header or length mismatch"));
            }
            if delivery.push(RawDive::new(mark.to_vec(), data)).is_break() {
                break;
            }
        }
        self.ready = true;
        Ok(delivery.finish())
    }
    /// Returns the link. This protocol has no documented logout command.
    #[must_use]
    pub fn into_inner(self) -> P {
        self.link
    }
}

/// Downloads mounted `DIVELOG/*.DLF` files, newest first by header start time.
///
/// Names are matched case-insensitively. `since` is the newest known header time,
/// in seconds since 2000-01-01. File fingerprints are that time in four little-endian
/// bytes and are distinct from BLE's opaque 20-byte fingerprints. `file_limit`
/// bounds each read; `file_count` bounds the number of DLF files inspected.
/// `tail` explicitly selects the disputed point-tail interpretation for validation.
///
/// # Errors
/// Rejects ambiguous or unsafe names, invalid logs, changed files and limits.
/// Propagates filesystem errors. A callback break stops before reading another file.
pub async fn download_files(
    store: &mut impl crate::transport::storage::FileStore,
    file_limit: usize,
    file_count: usize,
    tail: PointTail,
    fingerprint: Option<&[u8]>,
    cancelled: impl FnMut() -> bool,
    on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
) -> Result<DownloadOutcome> {
    use crate::{
        checksum::CRC_32_ISO_HDLC,
        transport::storage::{EntryKind, is_component},
    };
    let since = crate::download::since(fingerprint)?;
    let delivery = Delivery::new(cancelled, on_dive);
    let root = store.list("").await?;
    let mut directory = None;
    for entry in root {
        if !is_component(&entry.name) {
            return Err(invalid("unsafe root file component"));
        }
        if entry.kind == EntryKind::Directory
            && entry.name.eq_ignore_ascii_case("DIVELOG")
            && directory.replace(entry.name).is_some()
        {
            return Err(invalid("ambiguous DIVELOG directory"));
        }
    }
    let directory = directory.ok_or_else(|| invalid("missing DIVELOG directory"))?;
    let mut names = alloc::collections::BTreeSet::new();
    let mut records = Vec::new();
    let mut inspected = 0usize;
    for entry in store.list(&directory).await? {
        if !is_component(&entry.name) || !names.insert(entry.name.to_ascii_lowercase()) {
            return Err(invalid("unsafe or ambiguous DLF name"));
        }
        if entry.kind != EntryKind::File || !entry.name.to_ascii_lowercase().ends_with(".dlf") {
            continue;
        }
        inspected = inspected.saturating_add(1);
        if inspected > file_count {
            return Err(invalid("DLF file count"));
        }
        let path = format!("{directory}/{}", entry.name);
        let bytes = store.read(&path, file_limit).await?;
        let _ = parse(&bytes, tail)?;
        let time = Reader::new(&bytes).u32_le(8)?;
        if since.is_none_or(|known| time > known) {
            records.push((time, path, bytes.len(), CRC_32_ISO_HDLC.checksum(&bytes)));
        }
    }
    records.sort_by_key(|entry| core::cmp::Reverse(entry.0));
    for (time, path, length, checksum) in records {
        let bytes = store.read(&path, file_limit).await?;
        if bytes.len() != length || CRC_32_ISO_HDLC.checksum(&bytes) != checksum {
            return Err(invalid("DLF file changed during enumeration"));
        }
        if delivery
            .push(RawDive::new(time.to_le_bytes().to_vec(), bytes))
            .is_break()
        {
            break;
        }
    }
    Ok(delivery.finish())
}
