//! Mares command transport; caller supplies a configured serial or BLE stream.
use alloc::{format, vec, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    ring::Ring,
    transport::{ByteStream, Clock, Parity, SerialControl, SerialSettings, read_exact},
};

/// Ordering of command payloads relative to the acknowledgement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mode {
    /// Serial: wait for AA before sending arguments.
    Serial,
    /// Transparent BLE: arguments immediately follow the command.
    BleFixed,
    /// Variable BLE: wait for AA before arguments; segment framing needs packet API.
    BleVariable,
}

pub(crate) fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Mares: {message}"))
}
pub(crate) fn field<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    Reader::new(data).field(offset)
}
pub(crate) fn word(data: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(field(data, offset)?))
}
pub(crate) fn dword(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(field(data, offset)?))
}
pub(crate) fn byte(data: &[u8], offset: usize) -> Result<u8> {
    Ok(u8::from_le_bytes(field(data, offset)?))
}
pub(crate) fn date(
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
) -> Result<jiff::civil::DateTime> {
    jiff::civil::DateTime::new(
        i16::try_from(year).map_err(|_| invalid("year"))?,
        i8::try_from(month).map_err(|_| invalid("month"))?,
        i8::try_from(day).map_err(|_| invalid("day"))?,
        i8::try_from(hour).map_err(|_| invalid("hour"))?,
        i8::try_from(minute).map_err(|_| invalid("minute"))?,
        0,
        0,
    )
    .map_err(|_| invalid("invalid local date"))
}
/// Bounded command framing shared by Mares memory and object sessions.
pub struct SessionLink<S, C> {
    stream: S,
    clock: C,
    mode: Mode,
    failed: bool,
}
impl<S: ByteStream, C: Clock> SessionLink<S, C> {
    /// Wraps a configured link. Serial uses 115200 8E1; BLE is already subscribed.
    pub const fn new(stream: S, clock: C, mode: Mode) -> Self {
        Self {
            stream,
            clock,
            mode,
            failed: false,
        }
    }
    /// Discards stale input before identification.
    ///
    /// # Errors
    /// Returns transport errors while discarding stale input.
    pub async fn purge(&mut self) -> Result<()> {
        self.stream.purge().await
    }
    /// Executes a fixed-length command, with four retries after timeout/framing errors.
    /// An error or a dropped future poisons the session until the transport is returned.
    ///
    /// # Errors
    /// Returns failed-session, transport, timeout and framing errors.
    pub async fn command(&mut self, command: u8, payload: &[u8], length: usize) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("failed or interrupted session; reconnect"));
        }
        if length > 1_048_576 {
            return Err(invalid("reply length exceeds memory limit"));
        }
        self.failed = true;
        for attempt in 0..5 {
            let result = self.once(command, payload, length).await;
            let retry = matches!(result, Err(Error::Timeout | Error::Protocol(_)));
            if result.is_ok() {
                self.failed = false;
                return result;
            }
            if !retry || attempt == 4 {
                return result;
            }
            self.clock.sleep(Duration::from_secs(1)).await;
            self.stream.purge().await?;
        }
        Err(invalid("retry exhaustion"))
    }
    async fn once(&mut self, command: u8, payload: &[u8], length: usize) -> Result<Vec<u8>> {
        self.write(&[command, command ^ 0xa5]).await?;
        if self.mode == Mode::BleFixed {
            self.write(payload).await?;
        }
        let mut acknowledged = false;
        for _ in 0..1024 {
            if self.read_byte().await? == 0xaa {
                acknowledged = true;
                break;
            }
        }
        if !acknowledged {
            return Err(invalid("AA missing within 1024 bytes"));
        }
        if self.mode != Mode::BleFixed {
            self.write(payload).await?;
        }
        let mut data = Vec::new();
        let mut remaining = length;
        if matches!(command, 0xac | 0xfe) && length != 0 {
            let first = self.read_byte().await?;
            data.push(first);
            remaining = if first == 0x80 {
                15
            } else {
                length.saturating_sub(1)
            };
        }
        let mut tail = vec![0; remaining];
        self.read_exact(&mut tail).await?;
        data.extend_from_slice(&tail);
        if self.read_byte().await? != 0xea {
            return Err(invalid("EA trailer"));
        }
        Ok(data)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let size = if self.mode == Mode::Serial {
            data.len().max(1)
        } else {
            20
        };
        for chunk in data.chunks(size) {
            self.stream.write(chunk).await?;
        }
        Ok(())
    }
    async fn read_exact(&mut self, data: &mut [u8]) -> Result<()> {
        read_exact(&mut self.stream, data, Duration::from_secs(3)).await
    }

    async fn read_byte(&mut self) -> Result<u8> {
        let mut b = [0];
        self.read_exact(&mut b).await?;
        Ok(u8::from_le_bytes(b))
    }
    /// Returns the link for backend disconnection; Mares has no logout command.
    pub fn close(self) -> (S, C) {
        (self.stream, self.clock)
    }
}

pub(crate) fn linear_ring(
    image: &[u8],
    begin: usize,
    end: usize,
    cursor: usize,
) -> Result<Vec<u8>> {
    let begin = u32::try_from(begin).map_err(|_| invalid("ring begin"))?;
    let end = u32::try_from(end).map_err(|_| invalid("ring end"))?;
    let ring = Ring::new(begin, end)?;
    let cursor = if cursor == usize::try_from(end).map_err(|_| invalid("ring end"))? {
        begin
    } else {
        u32::try_from(cursor).map_err(|_| invalid("cursor"))?
    };
    let (first, second) = ring.segments(cursor, ring.len())?;
    let reader = Reader::new(image);
    let mut data = reader
        .slice(
            usize::try_from(first.start).map_err(|_| invalid("ring start"))?,
            usize::try_from(first.end.saturating_sub(first.start))
                .map_err(|_| invalid("ring length"))?,
        )?
        .to_vec();
    if let Some(second) = second {
        data.extend_from_slice(
            reader.slice(
                usize::try_from(second.start).map_err(|_| invalid("ring wrap"))?,
                usize::try_from(second.end.saturating_sub(second.start))
                    .map_err(|_| invalid("ring length"))?,
            )?,
        );
    }
    Ok(data)
}

/// Applies documented Mares binary serial settings: 115200 8E1, DTR/RTS low, then purge.
///
/// # Errors
/// Returns unsupported serial controls or transport errors without ignoring failures.
pub async fn configure_serial(stream: &mut impl SerialControl) -> Result<()> {
    let mut settings = SerialSettings::new(115_200)?;
    settings.parity = Parity::Even;
    stream.configure(settings).await?;
    stream.set_dtr(false).await?;
    stream.set_rts(false).await?;
    stream.purge().await
}

pub(crate) fn version_name(version: &[u8]) -> Result<&[u8]> {
    if version.len() != 140 {
        return Err(invalid("version length"));
    }
    let field = Reader::new(version).slice(0x46, 16)?;
    let length = field
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(field.len());
    if !field
        .get(length..)
        .is_some_and(|padding| padding.iter().all(|byte| *byte == 0))
    {
        return Err(invalid("version name padding"));
    }
    let name = field
        .get(..length)
        .ok_or_else(|| invalid("version name length"))?;
    Ok(name)
}
