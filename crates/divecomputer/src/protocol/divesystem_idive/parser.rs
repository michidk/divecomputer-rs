//! Pure decoding of documented 42-, 54- and 64-byte layouts.
use super::{APOS4, CommandSet, Identity, Layout, layout, model_set};
use crate::bytes::Reader;
use crate::error::invalid;
use crate::{
    Result,
    dive::{
        Deco, DecoModel, Dive, DiveMode, Event, EventKind, GasMix, GasUsage, Location, Salinity,
        Sample, Tank, TankPressure,
    },
    units::{Depth, GasFraction, Pressure, Temperature},
};
use alloc::{format, string::ToString, vec::Vec};
use core::time::Duration;

/// Parses header + records using the model from session identification. Exact total
/// length, recorded firmware, timestamps, gases, GPS and APOS4 time zones are checked.
/// A legacy-recorded iX3M log may use 64-byte records when downloaded by APOS4.
/// Ambiguous legacy offset 23, unrepresentable algorithm subtypes, compass headings
/// and unknown fields remain only in the caller's original raw bytes. Pre-APOS4
/// timestamps keep an unknown UTC offset; the host time zone is never used.
///
/// # Errors
/// Rejects unknown layouts, malformed headers, sample counts, dates, gases and pressures.
pub fn parse(data: &[u8], identity: &Identity) -> Result<Dive> {
    let session_layout = layout(identity.model, identity.firmware)?;
    let header = data
        .get(..session_layout.header)
        .ok_or_else(|| invalid("truncated header"))?;
    let recorded = u32::from_le_bytes(Reader::new(header).field(session_layout.firmware_offset)?);
    let recorded_layout = layout(identity.model, recorded)?;
    let count = usize::from(u16::from_le_bytes(Reader::new(header).field(1)?));
    let profile = data
        .get(session_layout.header..)
        .ok_or_else(|| invalid("profile offset"))?;
    let size = if model_set(identity.model)? == CommandSet::IX3m
        && profile.len() == count.saturating_mul(64)
    {
        64
    } else {
        recorded_layout.record
    };
    if profile.len() != count.saturating_mul(size) {
        return Err(invalid("sample count and exact profile length disagree"));
    }
    if recorded_layout.record == 64 && size != 64 {
        return Err(invalid("APOS4 recorded dive requires 64-byte records"));
    }
    let mut dive = decode_header(header, identity, recorded, session_layout, recorded_layout)?;
    let mut state = ProfileState::default();
    for record in profile.chunks_exact(size) {
        state.record(&mut dive, record, identity)?;
    }
    Ok(dive)
}
fn decode_header(
    header: &[u8],
    identity: &Identity,
    recorded: u32,
    session_layout: Layout,
    recorded_layout: Layout,
) -> Result<Dive> {
    let header_reader = Reader::new(header);
    let mut dive = Dive::default();
    dive.device.brand = Some(
        if identity.model >= 0x1000 {
            "Seac"
        } else if identity.model < 0x21 {
            "DiveSystem"
        } else {
            "Ratio"
        }
        .into(),
    );
    dive.device.model = Some(format!("model {:#06x}", identity.model));
    dive.device.serial = Some(identity.serial.to_string());
    dive.device.firmware = Some(recorded.to_string());
    dive.salinity = Some(if header_reader.u8(34)? == 0 {
        Salinity::Salt
    } else {
        Salinity::Fresh
    });
    dive.surface_pressure = Some(Pressure::from_bar(
        f64::from(header_reader.u16_le(11)?) / session_layout.atmospheric_divisor,
    ));
    let seconds = i64::from(u32::from_le_bytes(header_reader.field(7)?))
        .checked_add(1_199_145_600)
        .ok_or_else(|| invalid("start timestamp overflow"))?;
    let offset = if recorded_layout.record == APOS4.record {
        let zone = header_reader.u8(48)?;
        if zone % 2 != 0 {
            return Err(invalid("APOS4 time zone must be even"));
        }
        Some(
            i32::from(
                *ZONES
                    .get(usize::from(zone / 2))
                    .ok_or_else(|| invalid("APOS4 time zone outside table"))?,
            )
            .saturating_mul(60),
        )
    } else {
        None
    };
    let timestamp =
        jiff::Timestamp::from_second(seconds).map_err(|_| invalid("start timestamp range"))?;
    let zone = jiff::tz::Offset::from_seconds(offset.unwrap_or(0))
        .map_err(|_| invalid("UTC offset range"))?;
    dive.start = Some(zone.to_datetime(timestamp));
    dive.utc_offset = offset;
    Ok(dive)
}

#[derive(Default)]
struct ProfileState {
    previous_time: Option<u32>,
    active_gas: Option<usize>,
    gases: Vec<(u8, u8)>,
    transmitters: Vec<u8>,
    pending_location: Option<Location>,
}
impl ProfileState {
    fn record(&mut self, dive: &mut Dive, record: &[u8], identity: &Identity) -> Result<()> {
        let record_reader = Reader::new(record);
        if record.len() >= 54 && record_reader.u16_le(52)? == 1 {
            let longitude = f64::from(i32::from_le_bytes(record_reader.field(44)?)) / 10_000_000.0;
            let latitude = f64::from(i32::from_le_bytes(record_reader.field(48)?)) / 10_000_000.0;
            if !(-180.0..=180.0).contains(&longitude) || !(-90.0..=90.0).contains(&latitude) {
                return Err(invalid("GPS coordinates outside WGS84 range"));
            }
            self.pending_location = Some(Location::new(latitude, longitude));
            return Ok(());
        }
        let elapsed = u32::from_le_bytes(record_reader.field(2)?);
        if self
            .previous_time
            .is_some_and(|previous| elapsed <= previous)
        {
            return Err(invalid("sample time must strictly increase"));
        }
        self.previous_time = Some(elapsed);
        let time = Duration::from_secs(u64::from(elapsed));
        let mode = match record_reader.u8(18)? {
            0 => DiveMode::OpenCircuit,
            1 => DiveMode::SemiClosed,
            2 => DiveMode::ClosedCircuit,
            3 => DiveMode::Gauge,
            4 => DiveMode::Freedive,
            _ => return Err(invalid("unknown sample dive mode")),
        };
        if dive.mode.is_none() {
            dive.mode = Some(mode);
            // The core model has no ZHL subtype or unspecified VPM conservatism.
            // Only the explicit legacy Dual/GF encoding is representable losslessly.
            if !(0x60..0x1000).contains(&identity.model) && record_reader.u8(14)? == 2 {
                let high = record_reader.u8(15)?;
                let low = record_reader.u8(16)?;
                if low > 100 || high > 100 || low > high {
                    return Err(invalid("invalid gradient factors"));
                }
                dive.deco_model = Some(DecoModel::Buhlmann {
                    gf_low: low,
                    gf_high: high,
                });
            }
        }
        let mut sample = Sample::default();
        sample.time = time;
        let depth = Depth::from_metres(f64::from(record_reader.u16_le(6)?) / 10.0);
        sample.depth = Some(depth);
        if dive.max_depth.is_none_or(|maximum| depth > maximum) {
            dive.max_depth = Some(depth);
        }
        sample.temperature = Some(Temperature::from_celsius(
            f64::from(i16::from_le_bytes(record_reader.field(8)?)) / 10.0,
        ));
        sample.cns = Some(f64::from(record_reader.u16_le(29)?));
        if matches!(mode, DiveMode::ClosedCircuit | DiveMode::SemiClosed) {
            sample.setpoint = Some(Pressure::from_millibar(f64::from(
                record_reader.u16_le(19)?,
            )));
        }
        self.gas(dive, record, mode, time)?;
        let stop_depth = record_reader.u16_le(21)?;
        if stop_depth != 0 {
            let stop_time = if record.len() == 64 {
                let seconds = record_reader.u16_le(23)?;
                (seconds != u16::MAX).then(|| Duration::from_secs(u64::from(seconds)))
            } else {
                // Legacy offset 23 is disputed; the stop depth is unambiguous.
                None
            };
            sample.deco = Some(Deco::Stop {
                depth: Depth::from_metres(f64::from(stop_depth) / 10.0),
                time: stop_time,
            });
        }
        if record.len() == 64 {
            self.apos4(dive, record, &mut sample)?;
        }
        if dive.samples.is_empty() {
            dive.location = self.pending_location.take();
        } else {
            self.pending_location = None;
        }
        dive.duration = Some(time);
        dive.samples.push(sample);
        Ok(())
    }
    fn gas(
        &mut self,
        dive: &mut Dive,
        record: &[u8],
        mode: DiveMode,
        time: Duration,
    ) -> Result<()> {
        if matches!(
            mode,
            DiveMode::OpenCircuit | DiveMode::ClosedCircuit | DiveMode::SemiClosed
        ) {
            let oxygen = Reader::new(record).u8(10)?;
            let helium = Reader::new(record).u8(11)?;
            if oxygen == 0 || u16::from(oxygen).saturating_add(u16::from(helium)) > 100 {
                return Err(invalid("invalid breathing gas percentages"));
            }
            let gas =
                if let Some(index) = self.gases.iter().position(|pair| *pair == (oxygen, helium)) {
                    index
                } else {
                    if self.gases.len() >= 8 {
                        return Err(invalid("more than eight gas mixes"));
                    }
                    let index = self.gases.len();
                    self.gases.push((oxygen, helium));
                    dive.gas_mixes.push(GasMix::new(
                        GasFraction::from_percent(f64::from(oxygen)),
                        GasFraction::from_percent(f64::from(helium)),
                        Some(if mode == DiveMode::OpenCircuit {
                            GasUsage::OpenCircuit
                        } else {
                            GasUsage::Diluent
                        }),
                    ));
                    index
                };
            if self.active_gas != Some(gas) {
                dive.events
                    .push(Event::new(time, EventKind::GasSwitch { gas_mix: gas }));
                self.active_gas = Some(gas);
            }
        }
        Ok(())
    }
    fn apos4(&mut self, dive: &mut Dive, record: &[u8], sample: &mut Sample) -> Result<()> {
        let record_reader = Reader::new(record);
        let tts = record_reader.u16_le(25)?;
        if tts != u16::MAX {
            sample.time_to_surface = Some(Duration::from_secs(u64::from(tts)));
        }
        let tank = record_reader.u8(47)?;
        let tank_word = record_reader.u16_le(52)?;
        // Lost links and no-transmitter values must not create zero pressure tanks.
        if tank & 0xc0 == 0 && tank_word & 0x8000 != 0 {
            let raw_pressure = u16::from(record_reader.u8(49)?) | ((tank_word & 0x20) << 3);
            if raw_pressure != 0 {
                let transmitter = tank & 0x0f;
                let index = if let Some(index) =
                    self.transmitters.iter().position(|id| *id == transmitter)
                {
                    index
                } else {
                    if self.transmitters.len() >= 10 {
                        return Err(invalid("more than ten transmitters"));
                    }
                    let index = self.transmitters.len();
                    self.transmitters.push(transmitter);
                    let mut decoded = Tank::default();
                    decoded.name = Some(format!("transmitter ID {transmitter}"));
                    // The radio ID is not a transmitter serial, and breathing mix
                    // association is not established by this record.
                    dive.tanks.push(decoded);
                    index
                };
                let pressure = Pressure::from_bar(
                    f64::from(raw_pressure) * if tank & 0x20 != 0 { 2.0 } else { 1.0 },
                );
                let decoded = dive
                    .tanks
                    .get_mut(index)
                    .ok_or_else(|| invalid("tank index"))?;
                if decoded.begin_pressure.is_none() {
                    decoded.begin_pressure = Some(pressure);
                }
                decoded.end_pressure = Some(pressure);
                sample.pressures.push(TankPressure::new(index, pressure));
            }
        }
        Ok(())
    }
}

// Offsets in minutes, indexed by the even APOS4 header byte divided by two.
const ZONES: [i16; 42] = [
    -720, -660, -600, -570, -540, -480, -420, -360, -300, -270, -240, -210, -180, -120, -60, 0, 60,
    120, 180, 210, 240, 270, 300, 330, 345, 360, 390, 420, 480, 525, 540, 570, 585, 600, 630, 660,
    690, 720, 765, 780, 825, 840,
];
