//! Explicit FIT lap intervals, without inferred apnea boundaries.
use super::{Dive, DiveMode, Duration, Field, Result, fit, metadata, number, timestamp};
use crate::error::invalid;
use alloc::{collections::BTreeMap, vec, vec::Vec};

struct Lap {
    start: u32,
    end: u32,
    metadata: Dive,
}

fn index(fields: &[Field<'_>], field: u8) -> Result<u16> {
    let value = number(fields, field).ok_or_else(|| invalid("missing apnea lap index"))?;
    let value = u16::try_from(value).map_err(|_| invalid("apnea lap index range"))?;
    Ok(value & 0x0fff)
}
fn time(value: Option<u64>) -> Result<u32> {
    let value = value.ok_or_else(|| invalid("missing apnea lap timestamp"))?;
    let value = u32::try_from(value).map_err(|_| invalid("apnea lap timestamp range"))?;
    timestamp(u64::from(value))?;
    Ok(value)
}

fn summaries(data: &[u8], maximum_dives: usize) -> Result<BTreeMap<u16, Dive>> {
    let mut summaries = BTreeMap::new();
    let mut unindexed = false;
    fit::visit(data, |kind, fields, _| {
        if kind != 268 {
            return Ok(());
        }
        match number(fields, 0) {
            Some(19) => {
                let index = index(fields, 1)?;
                if summaries.contains_key(&index) {
                    return Err(invalid("duplicate apnea lap summary"));
                }
                if summaries.len() >= maximum_dives {
                    return Err(invalid("apnea dive count limit"));
                }
                let mut values = Dive::default();
                metadata(&mut values, &mut BTreeMap::new(), 268, fields)?;
                summaries.insert(index, values);
            }
            Some(18) => {}
            None => unindexed = true,
            Some(_) => return Err(invalid("unsupported apnea summary reference")),
        }
        Ok(())
    })?;
    if !summaries.is_empty() && unindexed {
        return Err(invalid("mixed indexed and unindexed apnea summaries"));
    }
    Ok(summaries)
}

fn intervals(data: &[u8], maximum_dives: usize) -> Result<Vec<Lap>> {
    let summaries = summaries(data, maximum_dives)?;
    if summaries.is_empty() {
        return Ok(Vec::new());
    }
    let mut laps = BTreeMap::new();
    fit::visit(data, |kind, fields, decoded_time| {
        if kind != 19 || number(fields, 254).is_none() {
            return Ok(());
        }
        let index = index(fields, 254)?;
        if !summaries.contains_key(&index) {
            return Ok(());
        }
        if laps.contains_key(&index) {
            return Err(invalid("duplicate apnea lap index"));
        }
        let mut values = Dive::default();
        values.location = super::start_position(fields)?;
        values.duration = number(fields, 7).map(Duration::from_millis);
        laps.insert(
            index,
            Lap {
                start: time(number(fields, 2))?,
                end: time(decoded_time.map(u64::from))?,
                metadata: values,
            },
        );
        Ok(())
    })?;
    let mut selected = Vec::with_capacity(summaries.len());
    for (index, summary) in summaries {
        let mut lap = laps
            .remove(&index)
            .ok_or_else(|| invalid("apnea summary references missing lap"))?;
        lap.metadata.number = summary.number;
        lap.metadata.avg_depth = summary.avg_depth;
        lap.metadata.max_depth = summary.max_depth;
        lap.metadata.duration = summary.duration.or(lap.metadata.duration);
        if lap.end < lap.start {
            return Err(invalid("reversed apnea lap interval"));
        }
        selected.push(lap);
    }
    selected.sort_by_key(|lap| lap.start);
    for pair in selected.windows(2) {
        let [left, right] = pair else { continue };
        if left.end > right.start || left.start == right.start {
            return Err(invalid("overlapping apnea lap intervals"));
        }
    }
    Ok(selected)
}

pub(crate) fn parse_dives(data: &[u8], maximum_dives: usize) -> Result<Vec<Dive>> {
    if maximum_dives == 0 {
        return Err(invalid("apnea dive count limit"));
    }
    let activity = super::parse(data)?;
    if activity.mode != Some(DiveMode::Freedive) {
        return Ok(vec![activity]);
    }
    let selected = intervals(data, maximum_dives)?;
    if selected.is_empty() {
        return Ok(vec![activity]);
    }
    let origin = super::inspect(data)?.ok_or_else(|| invalid("missing activity start"))?;
    recordings(activity, selected, origin)
}

fn recordings(mut activity: Dive, selected: Vec<Lap>, origin: u32) -> Result<Vec<Dive>> {
    let mut samples = core::mem::take(&mut activity.samples)
        .into_iter()
        .peekable();
    let mut events = core::mem::take(&mut activity.events).into_iter().peekable();
    activity.number = None;
    activity.duration = None;
    activity.avg_depth = None;
    activity.max_depth = None;
    activity.min_temperature = None;
    activity.max_temperature = None;
    activity.location = None;
    for tank in &mut activity.tanks {
        tank.begin_pressure = None;
        tank.end_pressure = None;
    }
    let mut dives = Vec::with_capacity(selected.len());
    let mut selected = selected.into_iter().peekable();
    while let Some(lap) = selected.next() {
        let start = Duration::from_secs(u64::from(
            lap.start
                .checked_sub(origin)
                .ok_or_else(|| invalid("apnea lap precedes activity"))?,
        ));
        let end = Duration::from_secs(u64::from(
            lap.end
                .checked_sub(origin)
                .ok_or_else(|| invalid("apnea lap precedes activity"))?,
        ));
        let shared_end = selected.peek().is_some_and(|next| next.start == lap.end);
        let belongs = |time: Duration| time < end || (time == end && !shared_end);
        let mut dive = activity.clone();
        dive.start = Some(
            timestamp(u64::from(lap.start))?
                .checked_add(jiff::Span::new().seconds(i64::from(dive.utc_offset.unwrap_or(0))))
                .map_err(|_| invalid("local apnea start time"))?,
        );
        dive.number = lap.metadata.number;
        dive.duration = lap.metadata.duration;
        dive.avg_depth = lap.metadata.avg_depth;
        dive.max_depth = lap.metadata.max_depth;
        dive.location = lap.metadata.location;
        while samples.peek().is_some_and(|sample| belongs(sample.time)) {
            let Some(mut sample) = samples.next() else {
                break;
            };
            if sample.time < start {
                continue;
            }
            sample.time = sample
                .time
                .checked_sub(start)
                .ok_or_else(|| invalid("apnea sample time"))?;
            for pressure in &sample.pressures {
                let tank = dive
                    .tanks
                    .get_mut(pressure.tank)
                    .ok_or_else(|| invalid("apnea tank index"))?;
                tank.begin_pressure.get_or_insert(pressure.pressure);
                tank.end_pressure = Some(pressure.pressure);
            }
            dive.samples.push(sample);
        }
        while events.peek().is_some_and(|event| belongs(event.time)) {
            let Some(mut event) = events.next() else {
                break;
            };
            if event.time < start {
                continue;
            }
            event.time = event
                .time
                .checked_sub(start)
                .ok_or_else(|| invalid("apnea event time"))?;
            dive.events.push(event);
        }
        dives.push(dive);
    }
    Ok(dives)
}
