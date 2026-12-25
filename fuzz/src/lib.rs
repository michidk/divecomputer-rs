//! Bounded parser fuzz entry points. Context bytes are synthetic host choices.
//! They are not device captures or evidence of model compatibility.
use divecomputer::protocol::{self as protocol, registry::Parser};

/// Canonical families, matching the pinned specification inventory.
pub const FAMILIES: &[&str] = &[
    "atomics-cobalt",
    "citizen-aqualand",
    "cochran-commander",
    "cressi-edy",
    "cressi-goa",
    "cressi-leonardo",
    "deepblu-cosmiq",
    "deepsix-excursion",
    "diverite-nitekq",
    "divesoft-freedom",
    "divesystem-idive",
    "garmin-descent",
    "halcyon-symbios",
    "hw-ostc-legacy",
    "hw-ostc3",
    "liquivision-lynx",
    "mares-genius",
    "mares-iconhd",
    "mares-nemo-puck-darwin",
    "mclean-extreme",
    "oceans-s1",
    "pelagic-atom2",
    "pelagic-i330r",
    "pelagic-veo250",
    "pelagic-vtpro",
    "reefnet-sensus",
    "seac-screen",
    "shearwater",
    "sporasub-sp2",
    "suunto-d9",
    "suunto-eonsteel",
    "suunto-solution-eon",
    "suunto-vyper",
    "tecdiving-divecomputereu",
    "tusa-dc-solar-link",
    "uwatec-aladin-memomouse",
    "uwatec-smart",
    "xdeep-black",
    "zeagle-n2ition3",
];

/// Uses one selector byte to choose a family, retaining independent context and record bytes.
pub fn exercise_all(input: &[u8]) {
    if let Some((&selector, data)) = input.split_first() {
        if let Some(family) = FAMILIES.get(usize::from(selector) % FAMILIES.len()) {
            exercise(family, data);
        }
    }
}
/// Fuzzes the actual typed parser with synthetic host context and unchanged record bytes.
/// The first eight bytes select context; remaining bytes are the record, up to 64 KiB.
pub fn exercise(family: &str, input: &[u8]) {
    let Some((control, data)) = input.split_at_checked(8) else {
        return;
    };
    if data.len() > 65536 {
        return;
    }
    if family == "garmin-descent" {
        let _ = protocol::garmin_descent::parse_dives(data, 64);
    }
    if family == "pelagic-atom2" {
        let _ = protocol::pelagic_atom2::parse_i450t_freedive(data);
    }
    if let Some(parser) = parser(family, control, data) {
        let _ = parser.parse(data);
    }
}
fn parser(family: &str, control: &[u8], data: &[u8]) -> Option<Parser> {
    let a = *control.first()?;
    let b = *control.get(1)?;
    let host = jiff::civil::DateTime::new(2026, 1, 1, 0, 0, 0, 0).ok()?;
    Some(match family {
        "atomics-cobalt" => Parser::AtomicsCobalt(
            protocol::atomics_cobalt::Context::new(1000.0 + f64::from(a)).ok()?,
        ),
        "citizen-aqualand" => Parser::CitizenAqualand,
        "cochran-commander" => {
            use protocol::cochran_commander::{Context, Model};
            let models = [
                Model::CommanderTm,
                Model::CommanderI,
                Model::CommanderIi,
                Model::Emc14,
                Model::Emc16,
                Model::Emc20h,
            ];
            Parser::CochranCommander(Context::new(*models.get(usize::from(a) % models.len())?))
        }
        "cressi-edy" => {
            use protocol::cressi_edy::Model;
            Parser::CressiEdy(
                *[Model::Edy, Model::Archimede, Model::Iq700].get(usize::from(a) % 3)?,
            )
        }
        "cressi-goa" => {
            use protocol::cressi_goa::{Identity, index};
            let mut raw = [0; 11];
            raw[4] = 2;
            raw[9] = a % 6;
            let identity = Identity::parse(&raw).ok()?;
            let (size, index_fp, record_fp) = if identity.format < 4 {
                (23, 17, 12)
            } else {
                (15, 3, 4)
            };
            let mut raw = vec![0; size];
            raw.get_mut(..2)?.copy_from_slice(data.get(..2)?);
            *raw.get_mut(2)? = b % 4;
            raw.get_mut(index_fp..index_fp + 6)?
                .copy_from_slice(data.get(record_fp..record_fp + 6)?);
            let entry = index(&identity, &raw).ok()?.pop()?;
            Parser::CressiGoa((identity, entry))
        }
        "cressi-leonardo" => {
            Parser::CressiLeonardo(protocol::cressi_leonardo::Identity::parse(&[1, 0, 0, 0]).ok()?)
        }
        "deepblu-cosmiq" => Parser::DeepbluCosmiq,
        "deepsix-excursion" => Parser::DeepsixExcursion,
        "diverite-nitekq" => Parser::DiveriteNitekq,
        "divesoft-freedom" => Parser::DivesoftFreedom(if a & 1 == 0 {
            protocol::divesoft_freedom::PointTail::Preserve
        } else {
            protocol::divesoft_freedom::PointTail::CeilingSetpoint
        }),
        "divesystem-idive" => {
            let model = if a & 1 == 0 { 3 } else { 0x21 };
            Parser::DivesystemIdive(
                protocol::divesystem_idive::Identity::new(model, 30_000_001, 0).ok()?,
            )
        }
        "garmin-descent" => Parser::GarminDescent,
        "halcyon-symbios" => Parser::HalcyonSymbios,
        "hw-ostc-legacy" => Parser::HwOstcLegacy(ostc_options(a, b)),
        "hw-ostc3" => {
            use protocol::hw_ostc3::LogFamily;
            Parser::HwOstc3((
                *[LogFamily::HwOs, LogFamily::Ostc4Or5, LogFamily::Frog].get(usize::from(a) % 3)?,
                ostc_options(a, b),
            ))
        }
        "liquivision-lynx" => {
            use protocol::liquivision_lynx::{Context, Model, SampleLayout, XenCrc};
            Parser::LiquivisionLynx(
                Context::new(
                    Model::Lynx,
                    0x6748_8404,
                    SampleLayout::Compact,
                    if a & 1 == 0 {
                        XenCrc::ExcludeTwo
                    } else {
                        XenCrc::WholeTail
                    },
                )
                .ok()?,
            )
        }
        "mares-genius" => Parser::MaresGenius,
        "mares-iconhd" => {
            use protocol::mares_iconhd::{Context, Model};
            let models = [
                Model::IconHd,
                Model::IconHdNet,
                Model::Matrix,
                Model::Puck,
                Model::Quad,
                Model::QuadLarge,
                Model::QuadAir,
                Model::Smart,
                Model::SmartAir,
                Model::SmartApnea,
            ];
            Parser::MaresIconhd(Context::new(*models.get(usize::from(a) % models.len())?))
        }
        "mares-nemo-puck-darwin" => {
            use protocol::mares_nemo_puck_darwin::{Context, Variant};
            Parser::MaresNemoPuckDarwin(Context::new(
                *[
                    Variant::Nemo,
                    Variant::Puck,
                    Variant::Darwin,
                    Variant::DarwinAir,
                ]
                .get(usize::from(a) % 4)?,
                b,
            ))
        }
        "mclean-extreme" => Parser::McleanExtreme,
        "oceans-s1" => Parser::OceansS1(4096),
        "pelagic-atom2" => {
            let count = protocol::pelagic_atom2::Model::all().count();
            Parser::PelagicAtom2((
                protocol::pelagic_atom2::Model::all().nth(usize::from(a) % count)?,
                2026,
            ))
        }
        "pelagic-i330r" => {
            use protocol::pelagic_i330r::Model;
            Parser::PelagicI330R(
                *[Model::I330r, Model::I330rConsole, Model::Dsx].get(usize::from(a) % 3)?,
            )
        }
        "pelagic-veo250" => Parser::PelagicVeo250(
            protocol::pelagic_veo250::Model::from_code(u16::from_be_bytes([
                0x42,
                0x47u8.saturating_add(a % 20),
            ]))
            .ok()?,
        ),
        "pelagic-vtpro" => {
            use protocol::pelagic_vtpro::Model;
            Parser::PelagicVtpro(
                *[
                    Model::Ai500,
                    Model::VersaPro,
                    Model::Atmos2,
                    Model::ProPlus2,
                ]
                .get(usize::from(a) % 4)?,
            )
        }
        "reefnet-sensus" => {
            use protocol::reefnet_sensus::{Identity, Model, ParseOptions};
            let model = *[Model::Original, Model::Pro, Model::Ultra].get(usize::from(a) % 3)?;
            Parser::ReefnetSensus(ParseOptions::new(
                Identity::new(model, b, 0, 1_000_000),
                host,
            ))
        }
        "seac-screen" => Parser::SeacScreen(if a & 1 == 0 { 16 } else { 0 }),
        "shearwater" => Parser::Shearwater,
        "sporasub-sp2" => Parser::SporasubSp2,
        "suunto-d9" => {
            use protocol::suunto_d9::{Model, ParseOptions};
            let codes = [
                0x0e, 0x10, 0x12, 0x15, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20,
            ];
            let mut options = ParseOptions::default();
            options.helo2_extra_block = b & 1 != 0;
            options.extended_gas_event = if b & 2 == 0 { None } else { Some(b & 4 != 0) };
            Parser::SuuntoD9((
                Model::new(*codes.get(usize::from(a) % codes.len())?).ok()?,
                options,
            ))
        }
        "suunto-eonsteel" => Parser::SuuntoEonSteel,
        "suunto-solution-eon" => Parser::SuuntoSolutionEon(if a & 1 == 0 {
            protocol::suunto_solution_eon::Model::Solution
        } else {
            protocol::suunto_solution_eon::Model::Eon
        }),
        "suunto-vyper" => Parser::SuuntoVyper(a & 1 != 0),
        "tecdiving-divecomputereu" => Parser::TecdivingDivecomputereu,
        "tusa-dc-solar-link" => {
            use protocol::tusa_dc_solar_link::{Markers, Model};
            Parser::TusaDcSolarLink((
                if a & 1 == 0 { Model::Iq1204 } else { Model::Z1 },
                if b & 1 == 0 {
                    Markers::Retain
                } else {
                    Markers::Skip
                },
            ))
        }
        "uwatec-aladin-memomouse" => Parser::UwatecAladinMemomouse(
            protocol::uwatec_aladin_memomouse::ClockCorrelation::new(host, 1_000_000),
        ),
        "uwatec-smart" => {
            use protocol::uwatec_smart::{LegacyTime, Model, ParseOptions};
            let codes = [
                0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x17, 0x18, 0x19, 0x1c, 0x20, 0x22, 0x24, 0x25,
                0x26, 0x28, 0x31, 0x32, 0x34, 0x42, 0x50, 0x51,
            ];
            let mut options = ParseOptions::default();
            options.max_samples = 4096;
            options.legacy_time = LegacyTime::Absolute {
                utc_offset_seconds: 0,
            };
            Parser::UwatecSmart((
                Model::from_code(*codes.get(usize::from(a) % codes.len())?).ok()?,
                options,
            ))
        }
        "xdeep-black" => Parser::XdeepBlack((
            data.get(..25)?.to_vec(),
            if a & 1 == 0 {
                protocol::xdeep_black::Timing::TickSeconds
            } else {
                protocol::xdeep_black::Timing::LegacyFiveSeconds
            },
        )),
        "zeagle-n2ition3" => Parser::ZeagleN2Ition3,
        _ => return None,
    })
}
fn ostc_options(a: u8, b: u8) -> protocol::hw_ostc3::ParseOptions {
    use protocol::hw_ostc3::{DatePolicy, ParseOptions, PressureUnit};
    let mut options = ParseOptions::default();
    options.date_policy = Some(if a & 1 == 0 {
        DatePolicy::DiveTime
    } else {
        DatePolicy::TotalRoundedMinutes
    });
    options.tank_pressure_unit = Some(if b & 1 == 0 {
        PressureUnit::Bar
    } else {
        PressureUnit::Decibar
    });
    options.tolerate_missing_ppo2 = a & 2 != 0;
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_family_has_a_reachable_typed_parser() {
        let data = [0; 512];
        for family in FAMILIES {
            let parser = parser(family, &[0; 8], &data)
                .unwrap_or_else(|| panic!("missing context for {family}"));
            assert_eq!(parser.family().id(), *family);
            let _ = parser.parse(&data);
        }
    }
}

mod frames;
pub use frames::{FRAMES, exercise_all_frames, exercise_frame};
