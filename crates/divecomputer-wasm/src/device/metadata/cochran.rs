//! Explicit Cochran timestamp and write-head interpretations saved with raw data.
use divecomputer_core::{Error, Result};
use divecomputer_protocol::cochran_commander::{Context, EmcCycle, Model, TickEpoch, TmWriteHead};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Epoch {
    Unknown,
    LocalMidnight,
    FiveHourShift,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WriteHead {
    BigEndian16,
    WordBigEndian32,
}
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Cycle {
    #[default]
    Raw,
    Interpret,
}

pub(crate) fn context(
    code: Option<u16>,
    epoch: Epoch,
    head: WriteHead,
    cycle: Cycle,
) -> Result<Context> {
    let model = match code {
        Some(0) => Model::CommanderTm,
        Some(1) => Model::CommanderI,
        Some(2) => Model::CommanderIi,
        Some(3) => Model::Emc14,
        Some(4) => Model::Emc16,
        Some(5) => Model::Emc20h,
        _ => return Err(Error::Unsupported("Cochran requires modelCode 0 through 5")),
    };
    let mut context = Context::new(model);
    context.epoch = match epoch {
        Epoch::Unknown => TickEpoch::Unknown,
        Epoch::LocalMidnight => TickEpoch::LocalMidnight,
        Epoch::FiveHourShift => TickEpoch::FiveHourShift,
    };
    context.tm_head = match head {
        WriteHead::BigEndian16 => TmWriteHead::BigEndian16,
        WriteHead::WordBigEndian32 => TmWriteHead::WordBigEndian32,
    };
    context.emc_cycle = match cycle {
        Cycle::Raw => EmcCycle::Raw,
        Cycle::Interpret => EmcCycle::Interpret,
    };
    Ok(context)
}
