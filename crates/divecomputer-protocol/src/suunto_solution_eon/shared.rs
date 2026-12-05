//! Checked byte access and serial adapter contract for legacy Suunto families.
use alloc::{format, vec, vec::Vec};
use core::time::Duration;
pub use divecomputer_core::transport::{Parity, SerialControl as SerialPort};
use divecomputer_core::{Error, Result, transport::ByteStream};
pub(crate) fn invalid(s: &str) -> Error {
    Error::Protocol(format!("Suunto: {s}"))
}
pub(crate) fn bytes(d: &[u8], p: usize, n: usize) -> Result<&[u8]> {
    divecomputer_core::bytes::Reader::new(d).slice(p, n)
}
pub(crate) fn byte(d: &[u8], p: usize) -> Result<u8> {
    divecomputer_core::bytes::Reader::new(d).u8(p)
}
pub(crate) fn word(d: &[u8], p: usize) -> Result<u16> {
    divecomputer_core::bytes::Reader::new(d).u16_le(p)
}
pub(crate) async fn read_exact<const TIMEOUT_MS: u64>(
    s: &mut impl ByteStream,
    n: usize,
) -> Result<Vec<u8>> {
    let mut d = vec![0; n];
    divecomputer_core::transport::read_exact(s, &mut d, Duration::from_millis(TIMEOUT_MS)).await?;
    Ok(d)
}
pub(crate) fn date(
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
) -> Result<jiff::civil::DateTime> {
    jiff::civil::DateTime::new(
        i16::try_from(year).map_err(|_| invalid("year"))?,
        i8::try_from(month).map_err(|_| invalid("month"))?,
        i8::try_from(day).map_err(|_| invalid("day"))?,
        i8::try_from(hour).map_err(|_| invalid("hour"))?,
        i8::try_from(minute).map_err(|_| invalid("minute"))?,
        i8::try_from(second).map_err(|_| invalid("second"))?,
        0,
    )
    .map_err(|_| invalid("local date/time"))
}
pub(crate) fn ring(d: &[u8], start: usize, end: usize, at: usize, n: usize) -> Result<Vec<u8>> {
    let cv = |v| u32::try_from(v).map_err(|_| invalid("ring address range"));
    let region = divecomputer_core::ring::Ring::new(cv(start)?, cv(end)?)?;
    let (first, second) = region.segments(cv(at)?, cv(n)?)?;
    let collect = |part: core::ops::Range<u32>| -> Result<&[u8]> {
        let begin = usize::try_from(part.start).map_err(|_| invalid("ring segment start"))?;
        let length =
            usize::try_from(part.end - part.start).map_err(|_| invalid("ring segment length"))?;
        bytes(d, begin, length)
    };
    let mut out = collect(first)?.to_vec();
    if let Some(second) = second {
        out.extend_from_slice(collect(second)?);
    }
    Ok(out)
}
