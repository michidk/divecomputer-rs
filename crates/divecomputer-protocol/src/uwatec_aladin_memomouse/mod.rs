//! Aladin and Memomouse serial downloads and shared records.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/uwatec-aladin-memomouse.html).
//!
//! Route selection is part of the session type. A direct Aladin session cannot send
//! Memomouse commands:
//! ```compile_fail
//! use divecomputer_core::{Result, transport::SerialControl};
//! use divecomputer_protocol::uwatec_aladin_memomouse::Session;
//! async fn wrong_route<S: SerialControl>(port: S) -> Result<()> {
//!     let mut session = Session::aladin(port).await?;
//!     session.download_memomouse(0, 4, 4096, 10, |_| core::ops::ControlFlow::Continue(())).await?;
//!     Ok(())
//! }
//! ```
//! ```compile_fail
//! use divecomputer_core::{Result, transport::{SerialControl, Clock}};
//! use divecomputer_protocol::uwatec_aladin_memomouse::Session;
//! async fn wrong_route<S: SerialControl>(port: S, clock: &impl Clock) -> Result<()> {
//!     let mut session = Session::memomouse(port, clock, 4, 4096).await?;
//!     session.download_aladin(8, None, |_| core::ops::ControlFlow::Continue(())).await?;
//!     Ok(())
//! }
//! ```
use alloc::{format, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    checksum::{Sum16, Xor8},
    dive::RawDive,
    transport::{ByteStream, Clock, SerialControl, SerialSettings, read_exact},
};
mod log;
pub use log::{ClockCorrelation, parse};
fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Aladin/Memomouse: {message}"))
}
/// Validates a logical Aladin transfer, including preamble and checksum.
///
/// # Errors
/// Rejects wrong length, preamble or additive checksum.
pub fn decode_image(logical: &[u8]) -> Result<&[u8]> {
    let r = Reader::new(logical);
    if logical.len() != 2050 || r.slice(0, 4)? != [0xaa, 0xaa, 0xaa, 0] {
        return Err(invalid("image geometry"));
    }
    if Sum16::of(r.slice(0, 2048)?).value() != r.u16_le(2048)? {
        return Err(invalid("image checksum"));
    }
    r.slice(4, 2044)
}
/// Extracts newest-first records from a complete 2044-byte image.
///
/// # Errors
/// Rejects invalid ring pointers, image geometry or record fields.
pub fn extract_image(image: &[u8], since: Option<u32>) -> Result<Vec<RawDive>> {
    if image.len() != 2044 {
        return Err(invalid("memory size"));
    }
    let r = Reader::new(image);
    let count = usize::from(r.u16_be(0x7f2)?).min(37);
    if count == 0 {
        return Ok(Vec::new());
    }
    let newest = usize::from(r.u8(0x7f4)?);
    if !(1..=37).contains(&newest) {
        return Err(invalid("newest logbook slot"));
    }
    let last = usize::from(r.u8(0x7f6)?)
        .saturating_add(usize::from((r.u8(0x7f7)? & 15) >> 1).saturating_mul(256));
    if last >= 1536 {
        return Err(invalid("profile pointer"));
    }
    let end = last.saturating_add(1) % 1536;
    let mut cursor = end;
    let mut previous = end;
    let mut scanned = 0usize;
    let mut output = Vec::new();
    for ordinal in 0..count {
        let slot = newest
            .saturating_add(36)
            .saturating_add(37)
            .saturating_sub(ordinal)
            % 37;
        let mut record = r.slice(0x7ed, 3)?.to_vec();
        record.push(r.u8(0x7bc)?);
        record.extend(r.slice(0x600usize.saturating_add(slot.saturating_mul(12)), 12)?);
        record
            .get_mut(11..15)
            .ok_or_else(|| invalid("timestamp"))?
            .reverse();
        let timestamp = Reader::new(&record).u32_le(11)?;
        if since.is_some_and(|value| timestamp <= value) {
            break;
        }
        let mut profile = Vec::new();
        while scanned < 1536 {
            cursor = cursor.saturating_add(1535) % 1536;
            scanned = scanned.saturating_add(1);
            if r.u8(cursor)? == 0xff {
                let length = previous
                    .saturating_add(1536)
                    .saturating_sub(cursor)
                    .saturating_sub(1)
                    % 1536;
                for offset in 0..length {
                    profile.push(r.u8(cursor.saturating_add(1).saturating_add(offset) % 1536)?);
                }
                previous = cursor;
                break;
            }
        }
        record.extend(
            u16::try_from(profile.len())
                .map_err(|_| invalid("profile size"))?
                .to_le_bytes(),
        );
        record.extend(profile);
        output.push(RawDive::new(timestamp.to_le_bytes().to_vec(), record));
    }
    Ok(output)
}
/// Extracts the first Memomouse record series and reverses it to newest first.
/// Stops at the repeated adjacent 18-byte header separating the two series.
///
/// # Errors
/// Rejects truncated headers/profiles and record counts over `maximum_records`.
pub fn extract_memomouse(body: &[u8], maximum_records: usize) -> Result<Vec<RawDive>> {
    let r = Reader::new(body);
    r.slice(0, 5)?;
    let mut offset = 5usize;
    let mut records = Vec::new();
    let mut previous = None;
    while offset < body.len() {
        let header = r.field::<18>(offset)?;
        if previous == Some(header) {
            break;
        }
        if records.len() >= maximum_records {
            return Err(invalid("record count limit"));
        }
        let length = 18usize.saturating_add(usize::from(Reader::new(&header).u16_le(16)?));
        let bytes = r.slice(offset, length)?;
        records.push(RawDive::new(
            Reader::new(bytes).slice(11, 4)?.to_vec(),
            bytes.to_vec(),
        ));
        previous = Some(header);
        offset = offset.saturating_add(length);
    }
    records.reverse();
    Ok(records)
}
/// One-shot serial transfer. Both routes lower DTR after success or error.
/// Type marker for a direct, device-initiated Aladin transfer.
#[derive(Debug)]
pub struct Aladin;
/// Type marker for host-commanded Memomouse transfers.
#[derive(Debug)]
pub struct Memomouse;
/// One-shot transfer whose route cannot be changed after serial configuration.
pub struct Session<S, R> {
    port: S,
    ready: bool,
    route: core::marker::PhantomData<R>,
}
impl<S: SerialControl> Session<S, Aladin> {
    /// Configures direct Aladin serial input at 19200 8N1 and powers its interface.
    ///
    /// # Errors
    /// Propagates serial configuration and line-control failures.
    pub async fn aladin(mut port: S) -> Result<Self> {
        port.configure(SerialSettings::new(19_200)?).await?;
        port.set_rts(false).await?;
        port.set_dtr(true).await?;
        Ok(Self {
            port,
            ready: true,
            route: core::marker::PhantomData,
        })
    }
    /// Waits at most `maximum_bytes` input attempts for the wire preamble, then reads
    /// and validates the full image. Clock correlation must be supplied by the host.
    ///
    /// # Errors
    /// Rejects exhausted wait budgets, checksum errors, malformed memory and reuse.
    pub async fn download_aladin(
        &mut self,
        maximum_bytes: usize,
        since: Option<u32>,
        mut callback: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<u32> {
        if !self.ready {
            return Err(invalid("session already consumed"));
        }
        self.ready = false;
        let result = self.aladin_inner(maximum_bytes, since, &mut callback).await;
        let cleanup = self.port.set_dtr(false).await;
        let clock = result?;
        cleanup?;
        Ok(clock)
    }
    async fn aladin_inner(
        &mut self,
        budget: usize,
        since: Option<u32>,
        callback: &mut impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<u32> {
        let preamble = [0x55, 0x55, 0x55, 0];
        let mut matched = 0usize;
        for _ in 0..budget {
            let mut byte = [0];
            match read_exact(&mut self.port, &mut byte, Duration::from_secs(3)).await {
                Err(Error::Timeout) => {
                    matched = 0;
                    continue;
                }
                result => result?,
            }
            let value = Reader::new(&byte).u8(0)?;
            if Some(&value) == preamble.get(matched) {
                matched = matched.saturating_add(1);
            } else {
                matched = usize::from(value == 0x55);
            }
            if matched == 4 {
                break;
            }
        }
        if matched != 4 {
            return Err(Error::Timeout);
        }
        let mut bytes = alloc::vec![0;2050];
        bytes
            .get_mut(..4)
            .ok_or_else(|| invalid("preamble buffer"))?
            .copy_from_slice(&preamble);
        read_exact(
            &mut self.port,
            bytes.get_mut(4..).ok_or_else(|| invalid("image buffer"))?,
            Duration::from_secs(3),
        )
        .await?;
        for byte in &mut bytes {
            *byte = byte.reverse_bits();
        }
        let image = decode_image(&bytes)?;
        let clock = Reader::new(image).u32_be(0x7f8)?;
        for raw in extract_image(image, since)? {
            if callback(raw).is_break() {
                break;
            }
        }
        Ok(clock)
    }
}
impl<S: SerialControl> Session<S, Memomouse> {
    /// Configures Memomouse, cycles DTR and reads its bounded greeting.
    /// `maximum_attempts` bounds user-dependent waiting. `maximum_body` bounds allocation.
    ///
    /// # Errors
    /// Rejects malformed packets, exhausted retries and transport failures.
    pub async fn memomouse(
        mut port: S,
        clock: &impl Clock,
        maximum_attempts: usize,
        maximum_body: usize,
    ) -> Result<Self> {
        port.configure(SerialSettings::new(9600)?).await?;
        port.set_rts(false).await?;
        port.set_dtr(false).await?;
        clock.sleep(Duration::from_millis(500)).await;
        port.set_dtr(true).await?;
        let result = inner_packet(&mut port, maximum_attempts, maximum_body).await;
        if let Err(error) = result {
            let _ = port.set_dtr(false).await;
            return Err(error);
        }
        clock.sleep(Duration::from_millis(50)).await;
        Ok(Self {
            port,
            ready: true,
            route: core::marker::PhantomData,
        })
    }
    /// Requests records since a device-clock timestamp. Budgets bound packet retries,
    /// allocation and record count. A failed transfer cannot be reused.
    ///
    /// # Errors
    /// Rejects malformed replies, count/size limits and transport failures.
    pub async fn download_memomouse(
        &mut self,
        since: u32,
        attempts: usize,
        maximum_body: usize,
        maximum_records: usize,
        mut callback: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<u32> {
        if !self.ready {
            return Err(invalid("session already consumed"));
        }
        self.ready = false;
        let result = self
            .memomouse_inner(
                since,
                attempts,
                maximum_body,
                maximum_records,
                &mut callback,
            )
            .await;
        let cleanup = self.port.set_dtr(false).await;
        let clock = result?;
        cleanup?;
        Ok(clock)
    }
    async fn memomouse_inner(
        &mut self,
        since: u32,
        attempts: usize,
        limit: usize,
        count: usize,
        callback: &mut impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<u32> {
        let mut command = alloc::vec![7, 5, 0, 0x55];
        command.extend(since.to_le_bytes());
        command.push(Xor8::of(&command).value());
        for byte in &mut command {
            *byte = byte.reverse_bits();
        }
        let mut accepted = false;
        for _ in 0..attempts {
            self.port.write(&command).await?;
            let mut ack = [0];
            read_exact(&mut self.port, &mut ack, Duration::from_secs(1)).await?;
            match ack {
                [0x60] => {
                    accepted = true;
                    break;
                }
                [0xa8] => self.port.purge().await?,
                _ => return Err(invalid("command acknowledgment")),
            }
        }
        if !accepted {
            return Err(Error::Timeout);
        }
        let body = inner_packet(&mut self.port, attempts, limit).await?;
        let clock = Reader::new(&body).u32_le(1)?;
        for raw in extract_memomouse(&body, count)? {
            if callback(raw).is_break() {
                break;
            }
        }
        Ok(clock)
    }
}
impl<S: SerialControl, R> Session<S, R> {
    /// Lowers DTR and returns the transport, including after failed transfers.
    ///
    /// # Errors
    /// Propagates line-control errors.
    pub async fn close(mut self) -> Result<S> {
        self.port.set_dtr(false).await?;
        Ok(self.port)
    }
}
async fn outer_packet(port: &mut impl ByteStream, attempts: usize) -> Result<Vec<u8>> {
    for _ in 0..attempts {
        let mut first = [0];
        match read_exact(port, &mut first, Duration::from_millis(300)).await {
            Err(Error::Timeout) => {
                port.purge().await?;
                port.write(&[0xa8]).await?;
                continue;
            }
            result => result?,
        }
        let length = Reader::new(&first).u8(0)?.reverse_bits();
        if length <= 126 && length != 0 {
            let mut rest = alloc::vec![0;usize::from(length).saturating_add(1)];
            read_exact(port, &mut rest, Duration::from_secs(1)).await?;
            for byte in &mut rest {
                *byte = byte.reverse_bits();
            }
            let mut checked = alloc::vec![length];
            checked.extend(&rest);
            if Xor8::of(&checked).value() == 0 {
                port.write(&[0x60]).await?;
                rest.pop();
                return Ok(rest);
            }
        }
        port.purge().await?;
        port.write(&[0xa8]).await?;
    }
    Err(Error::Timeout)
}
async fn inner_packet(
    port: &mut impl ByteStream,
    attempts: usize,
    maximum: usize,
) -> Result<Vec<u8>> {
    let mut bytes = outer_packet(port, attempts).await?;
    let length = usize::from(Reader::new(&bytes).u16_le(0)?);
    if length > maximum {
        return Err(invalid("inner body limit"));
    }
    let total = length.saturating_add(3);
    while bytes.len() < total {
        let packet = outer_packet(port, attempts).await?;
        if bytes.len().saturating_add(packet.len()) > total {
            return Err(invalid("excess inner payload"));
        }
        bytes.extend(packet);
    }
    if bytes.len() != total || Xor8::of(&bytes).value() != 0 {
        return Err(invalid("inner length or checksum"));
    }
    Ok(Reader::new(&bytes).slice(2, length)?.to_vec())
}
