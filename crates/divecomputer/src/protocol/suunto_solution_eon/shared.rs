//! Checked byte access and serial adapter contract for legacy Suunto families.
use crate::Result;
use crate::bytes::Reader;
use crate::error::invalid;
pub use crate::transport::{Parity, SerialControl as SerialPort};
use alloc::vec::Vec;
pub(crate) fn ring(d: &[u8], start: usize, end: usize, at: usize, n: usize) -> Result<Vec<u8>> {
    let cv = |v| u32::try_from(v).map_err(|_| invalid("ring address range"));
    let region = crate::ring::Ring::new(cv(start)?, cv(end)?)?;
    let (first, second) = region.segments(cv(at)?, cv(n)?)?;
    let collect = |part: core::ops::Range<u32>| -> Result<&[u8]> {
        let begin = usize::try_from(part.start).map_err(|_| invalid("ring segment start"))?;
        let length =
            usize::try_from(part.end - part.start).map_err(|_| invalid("ring segment length"))?;
        Reader::new(d).slice(begin, length)
    };
    let mut out = collect(first)?.to_vec();
    if let Some(second) = second {
        out.extend_from_slice(collect(second)?);
    }
    Ok(out)
}
