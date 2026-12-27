//! Internal Cressi byte access and serial capability helpers.
use crate::error::invalid;
use crate::{
    Result,
    bytes::Reader,
    dive::{Dive, GasMix, Sample},
    ring::Ring,
    transport::{SerialControl, SerialSettings},
    units::{Depth, GasFraction},
};
use alloc::vec::Vec;
use core::time::Duration;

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
        result.extend_from_slice(Reader::new(data).slice(start, length)?);
    }
    Ok(result)
}
