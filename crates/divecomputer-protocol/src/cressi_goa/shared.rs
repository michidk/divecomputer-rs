//! Internal Cressi byte access and serial capability helpers.
use alloc::{format, vec, vec::Vec};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    dive::{Dive, GasMix, Sample},
    ring::Ring,
    transport::{ByteStream, SerialControl, SerialSettings},
    units::{Depth, GasFraction},
};

pub(crate) fn invalid(field: &str) -> Error {
    Error::Protocol(format!("Cressi: {field}"))
}
pub(crate) fn bytes(data: &[u8], offset: usize, count: usize) -> Result<&[u8]> {
    Reader::new(data).slice(offset, count)
}
pub(crate) fn byte(data: &[u8], offset: usize) -> Result<u8> {
    Reader::new(data).u8(offset)
}
pub(crate) fn word(data: &[u8], offset: usize) -> Result<u16> {
    Reader::new(data).u16_le(offset)
}
pub(crate) async fn read_exact(
    stream: &mut impl ByteStream,
    count: usize,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let mut data = vec![0; count];
    divecomputer_core::transport::read_exact(stream, &mut data, timeout).await?;
    Ok(data)
}
pub(crate) async fn configure_port(
    stream: &mut impl SerialControl,
    baud: u32,
    dtr: bool,
    rts: bool,
) -> Result<()> {
    stream.configure(SerialSettings::new(baud)?).await?;
    stream.set_dtr(dtr).await?;
    stream.set_rts(rts).await
}
pub(crate) fn date(
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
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
    .map_err(|_| invalid("invalid local date/time"))
}
pub(crate) fn gas(oxygen: u8) -> Result<GasMix> {
    if oxygen > 100 {
        return Err(invalid("oxygen exceeds 100 percent"));
    }
    Ok(GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(0.0),
        None,
    ))
}
pub(crate) fn sample(dive: &mut Dive, time: Duration, depth: u16) {
    let mut sample = Sample::default();
    sample.time = time;
    sample.depth = Some(Depth::from_metres(f64::from(depth) / 10.0));
    dive.samples.push(sample);
}
pub(crate) fn ring(
    data: &[u8],
    start: usize,
    end: usize,
    at: usize,
    count: usize,
) -> Result<Vec<u8>> {
    let address = |n| u32::try_from(n).map_err(|_| invalid("ring address range"));
    let ring = Ring::new(address(start)?, address(end)?)?;
    let (first, second) = ring.segments(address(at)?, address(count)?)?;
    let mut result = Vec::with_capacity(count);
    for segment in core::iter::once(first).chain(second) {
        let start = usize::try_from(segment.start).map_err(|_| invalid("ring start"))?;
        let length = usize::try_from(segment.end.saturating_sub(segment.start))
            .map_err(|_| invalid("ring length"))?;
        result.extend_from_slice(bytes(data, start, length)?);
    }
    Ok(result)
}
