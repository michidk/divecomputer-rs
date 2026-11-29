//! Citizen Hyper Aqualand download and packed decimal parser.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/citizen-aqualand.html).

use alloc::{format, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    dive::{Dive, DiveMode, RawDive, Sample},
    transport::{Clock, SerialControl, SerialSettings, read_exact},
    units::{Depth, Temperature},
};
fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Aqualand: {message}"))
}
/// One-shot transfer with DTR enabled. Close the session even after errors.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    available: bool,
    max_blocks: u16,
}
impl<S: SerialControl, C: Clock> Session<S, C> {
    /// Configures 4800 8N1, purges the port and raises DTR.
    /// `max_blocks` bounds memory use for a device without a wire length field.
    ///
    /// # Errors
    /// Rejects zero block limits and propagates serial configuration failures.
    pub async fn open(mut stream: S, clock: C, max_blocks: u16) -> Result<Self> {
        if max_blocks == 0 {
            return Err(invalid("zero block limit"));
        }
        stream.configure(SerialSettings::new(4800)?).await?;
        clock.sleep(Duration::from_millis(300)).await;
        stream.purge().await?;
        stream.set_dtr(true).await?;
        Ok(Self {
            stream,
            clock,
            available: true,
            max_blocks,
        })
    }
    /// Reads 32-byte blocks until the final byte is FF and emits at most one dive.
    /// Always clears DTR before returning, including transfer and callback cancellation.
    /// The extra final FF request follows the documented reference behavior.
    ///
    /// # Errors
    /// Rejects session reuse, a fingerprint other than eight bytes and missing termination.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut callback: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        if !self.available {
            return Err(invalid("session already used"));
        }
        if fingerprint.is_some_and(|v| v.len() != 8) {
            return Err(invalid("fingerprint length"));
        }
        self.available = false;
        let result = self.transfer().await;
        let cleanup = self.stream.set_dtr(false).await;
        let data = result?;
        cleanup?;
        let mark = Reader::new(&data).slice(5, 8)?.to_vec();
        if fingerprint != Some(mark.as_slice()) {
            let _ = callback(RawDive::new(mark, data));
        }
        Ok(())
    }
    async fn transfer(&mut self) -> Result<Vec<u8>> {
        self.stream.write(&[0x7f]).await?;
        self.clock.sleep(Duration::from_millis(1200)).await;
        let mut data = Vec::new();
        for _ in 0..self.max_blocks {
            self.stream.write(&[0xff]).await?;
            let mut block = [0; 32];
            read_exact(&mut self.stream, &mut block, Duration::from_secs(1)).await?;
            data.extend(block);
            if block.last() == Some(&0xff) {
                self.stream.write(&[0xff]).await?;
                return Ok(data);
            }
        }
        Err(invalid("block limit reached before termination"))
    }
    /// Clears DTR and returns the serial link.
    ///
    /// # Errors
    /// Propagates serial line-control failures.
    pub async fn close(mut self) -> Result<S> {
        self.stream.set_dtr(false).await?;
        Ok(self.stream)
    }
}
fn nibble(data: &[u8], index: usize) -> Result<u8> {
    let byte = Reader::new(data).u8(index / 2)?;
    Ok(if index % 2 == 0 { byte >> 4 } else { byte & 15 })
}
fn decimal(data: &[u8], index: usize, count: usize) -> Result<u16> {
    let mut value = 0u16;
    for offset in 0..count {
        let digit = nibble(data, index.saturating_add(offset))?;
        if digit > 9 {
            return Err(invalid("nondecimal packed digit"));
        }
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(u16::from(digit)))
            .ok_or_else(|| invalid("decimal width"))?;
    }
    Ok(value)
}
fn table(data: &[u8], mut index: usize, marker: u8) -> Result<(Vec<u16>, usize)> {
    let mut values = Vec::new();
    let r = Reader::new(data);
    loop {
        let byte = index / 2;
        if r.u8(byte)? == marker || r.u8(byte.saturating_add(1))? == marker {
            // Round to the next byte boundary only when at the low nibble.
            let aligned = if r.u8(byte)? == marker {
                byte
            } else {
                byte.saturating_add(1)
            };
            if r.u8(aligned)? != marker {
                return Err(invalid("table marker alignment"));
            }
            return Ok((values, aligned.saturating_add(1).saturating_mul(2)));
        }
        values.push(decimal(data, index, 3)?);
        index = index.saturating_add(3);
    }
}
/// Parses the record's BCD calendar, depth table and temperature table.
/// Metric/imperial units follow the saved header flag. Each twelfth bogus 999 depth
/// requires both neighbours and becomes their mean; sample times are retained.
///
/// # Errors
/// Rejects truncated blocks, invalid decimal digits/calendar, table alignment and
/// missing neighbours for bogus readings. Undecoded trailing padding remains raw.
pub fn parse(data: &[u8]) -> Result<Dive> {
    if data.len() < 32 || data.len() % 32 != 0 || data.last() != Some(&0xff) {
        return Err(invalid("complete block record required"));
    }
    let r = Reader::new(data);
    let imperial = r.u8(4)? == 0xa6;
    let cv = |byte: usize| -> Result<i8> {
        i8::try_from(decimal(data, byte.saturating_mul(2), 2)?)
            .map_err(|_| invalid("calendar field"))
    };
    let year = decimal(data, 10, 2)?
        .checked_mul(100)
        .and_then(|v| v.checked_add(decimal(data, 12, 2).ok()?))
        .ok_or_else(|| invalid("calendar year"))?;
    let start = jiff::civil::DateTime::new(
        i16::try_from(year).map_err(|_| invalid("year range"))?,
        cv(7)?,
        cv(8)?,
        cv(10)?,
        cv(11)?,
        cv(12)?,
        0,
    )
    .map_err(|_| invalid("calendar"))?;
    let mut dive = Dive::default();
    dive.start = Some(start);
    dive.mode = Some(DiveMode::Gauge);
    dive.device.brand = Some("Citizen".into());
    dive.device.model = Some("Hyper Aqualand".into());
    let depth = |v: f64| {
        if imperial {
            Depth::from_feet(v)
        } else {
            Depth::from_metres(v / 10.0)
        }
    };
    dive.max_depth = Some(depth(f64::from(decimal(data, 0x24, 3)?)));
    dive.duration = Some(Duration::from_secs(
        u64::from(decimal(data, 0x2d, 3)?).saturating_mul(60),
    ));
    let (depths, next) = table(data, 64, 0xef)?;
    let (temperatures, _) = table(data, next, 0xff)?;
    for (i, raw) in depths.iter().copied().enumerate() {
        let value = if i.saturating_add(1) % 12 == 0 && raw == 999 {
            let previous = depths
                .get(i.saturating_sub(1))
                .ok_or_else(|| invalid("bogus depth previous"))?;
            let next = depths
                .get(i.saturating_add(1))
                .ok_or_else(|| invalid("bogus depth next"))?;
            f64::midpoint(f64::from(*previous), f64::from(*next))
        } else {
            f64::from(raw)
        };
        let seconds = u64::try_from(i)
            .map_err(|_| invalid("sample count"))?
            .saturating_add(1)
            .saturating_mul(5);
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(seconds);
        sample.depth = Some(depth(value));
        let temp_index =
            usize::try_from(seconds / 300).map_err(|_| invalid("temperature index"))?;
        sample.temperature = temperatures.get(temp_index).map(|v| {
            if imperial {
                Temperature::from_fahrenheit(f64::from(*v))
            } else {
                Temperature::from_celsius(f64::from(*v) / 10.0)
            }
        });
        dive.samples.push(sample);
    }
    Ok(dive)
}
