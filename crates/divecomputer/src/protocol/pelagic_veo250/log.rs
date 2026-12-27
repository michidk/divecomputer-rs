use super::{Model, common::deco};
use crate::bytes::Reader;
use crate::civil::datetime;
use crate::error::invalid;
use crate::{
    Result,
    dive::{Dive, GasMix, Sample},
    units::{Depth, GasFraction, Temperature},
};
use alloc::format;
use core::time::Duration;
/// Parses a Veo record containing an 8-byte entry, 32-byte header, samples and footer.
///
/// The documented year composition is used. No timezone is inferred.
/// # Errors
/// Truncated/misaligned records, invalid dates or gas composition.
pub fn parse(data: &[u8], model: Model) -> Result<Dive> {
    let reader = Reader::new(data);
    let end = data
        .len()
        .checked_sub(16)
        .filter(|&end| end >= 40 && end.saturating_sub(40) % 8 == 0)
        .ok_or_else(|| invalid("Veo record geometry"))?;
    let footer = data.get(end..).ok_or_else(|| invalid("Veo footer"))?;
    let mut dive = Dive::default();
    let offset = match model {
        Model::Veo200 | Model::Veo250 => 3,
        Model::ReactPro => 2,
        _ => 0,
    };
    let year = 2000i16
        .saturating_add(i16::from(reader.u8(5)? >> 4))
        .saturating_add(i16::from((reader.u8(1)? & 0xe0) >> 1))
        .saturating_add(offset);
    dive.start = Some(datetime(
        year,
        reader.u8(7)? >> 4,
        reader.u8(1)? & 31,
        reader.u8(3)?,
        reader.u8(2)?,
        0,
    )?);
    dive.device.model = Some(format!("Pelagic {:04X}", model.code()));
    let oxygen = match Reader::new(footer).u8(6)? {
        0 => 21,
        n => n,
    };
    if oxygen > 100 {
        return Err(invalid("Veo oxygen"));
    }
    dive.gas_mixes.push(GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(0.0),
        None,
    ));
    dive.duration = Some(Duration::from_secs(
        u64::from(Reader::new(footer).u8(3)?)
            .saturating_mul(60)
            .saturating_add(u64::from(Reader::new(footer).u8(4)?).saturating_mul(3600)),
    ));
    let shifted = matches!(model, Model::ReactPro | Model::ReactProWhite);
    let index = (reader.u8(0x27)? & 3).saturating_add(u8::from(shifted)) % 4;
    let interval = match index {
        0 => 2,
        1 => 15,
        2 => 30,
        _ => 60,
    };
    let special = matches!(
        model,
        Model::ReactPro | Model::ReactProWhite | Model::Insight
    );
    let mut elapsed = 0u64;
    let mut max_depth = 0u8;
    for raw in data
        .get(40..end)
        .ok_or_else(|| invalid("Veo samples"))?
        .as_chunks::<8>()
        .0
    {
        if raw.iter().all(|&b| b == 0) {
            continue;
        }
        elapsed = elapsed
            .checked_add(interval)
            .ok_or_else(|| invalid("Veo sample time"))?;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(elapsed);
        let depth = Reader::new(raw).u8(2)?;
        max_depth = max_depth.max(depth);
        sample.depth = Some(Depth::from_feet(f64::from(depth)));
        sample.temperature = Some(Temperature::from_fahrenheit(f64::from(
            Reader::new(raw).u8(if special { 6 } else { 7 })?,
        )));
        let stop = (Reader::new(raw).u8(if special { 7 } else { 5 })? >> 4).saturating_mul(10);
        let minutes = if special {
            (u16::from(Reader::new(raw).u8(3)? & 0xc0) << 2) | u16::from(Reader::new(raw).u8(4)?)
        } else {
            Reader::new(raw).u16_le(4)? & 0x0fff
        };
        sample.deco = Some(deco(stop, minutes));
        dive.samples.push(sample);
    }
    dive.max_depth = Some(Depth::from_feet(f64::from(max_depth)));
    Ok(dive)
}
