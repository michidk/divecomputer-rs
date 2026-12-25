//! Serial picker choices derived from the compiled application routes.
use super::super::metadata::mares::{LEGACY_CHOICES, MEMORY_CHOICES};
use super::super::metadata::ostc::{Generation, Options};
use super::super::{ParserContext, RawMetadata, metadata::LegacySuuntoModel};
use divecomputer::protocol::pelagic_atom2::Model;
use serde::Serialize;
use wasm_bindgen::prelude::*;

#[derive(Serialize)]
struct Choice {
    label: String,
    metadata: RawMetadata,
}

/// Returns the serial model choices supported by this browser build.
/// The selected `metadata` is passed unchanged to `downloadSerialDevice`.
///
/// # Errors
/// Returns an error if serializing the compiled choice table fails.
#[wasm_bindgen(js_name = serialProfiles)]
pub fn serial_profiles() -> Result<JsValue, JsError> {
    let mut choices = Vec::new();
    let metadata = base_metadata;
    add_mares(&mut choices);
    add_smart(&mut choices);
    add_cochran(&mut choices);
    add_aladin(&mut choices);
    add_liquivision(&mut choices);
    for (family, label) in SIMPLE_CHOICES.iter().copied() {
        choices.push(Choice {
            label: label.into(),
            metadata: metadata(family),
        });
    }
    for (model, label) in [
        (LegacySuuntoModel::Solution, "Suunto Solution"),
        (LegacySuuntoModel::Eon, "Suunto EON (legacy)"),
    ] {
        let mut metadata = metadata("suunto-solution-eon");
        metadata.parser_context = Some(ParserContext::SuuntoLegacy { model });
        choices.push(Choice {
            label: label.into(),
            metadata,
        });
    }
    for (family, code, label) in MODEL_CHOICES.iter().copied() {
        let mut metadata = metadata(family);
        metadata.model_code = Some(code);
        if family == "suunto-d9" {
            metadata.parser_context = Some(ParserContext::D9 {
                helo2_extra_block: false,
                extended_gas_event: None,
            });
        }
        choices.push(Choice {
            label: label.into(),
            metadata,
        });
    }
    let mut legacy = metadata("hw-ostc-legacy");
    legacy.parser_context = Some(ParserContext::OstcLegacy {
        options: Options::default(),
    });
    choices.push(Choice {
        label: "OSTC / Mk2 / 2N / 2C (legacy PIC18)".into(),
        metadata: legacy,
    });
    for (generation, label) in [
        (Generation::HwOs, "OSTC hwOS / Sport / Tech"),
        (Generation::Ostc4Or5, "OSTC 4 / 5"),
        (Generation::Frog, "Heinrichs Weikamp Frog"),
    ] {
        let mut metadata = metadata("hw-ostc3");
        metadata.parser_context = Some(ParserContext::Ostc {
            generation,
            options: Options::default(),
            pre_093_extra_subtract: None,
        });
        choices.push(Choice {
            label: label.into(),
            metadata,
        });
    }
    for model in Model::all() {
        let mut metadata = metadata("pelagic-atom2");
        metadata.model_code = Some(model.code());
        choices.push(Choice {
            label: model.name().into(),
            metadata,
        });
    }
    let mut freedive = metadata("pelagic-atom2");
    freedive.model_code = Some(0x4641);
    freedive.parser_context = Some(ParserContext::Pelagic {
        logbook: super::super::metadata::PelagicLogbook::I450tFreedive,
    });
    choices.push(Choice {
        label: "Aqualung i450T (alternate freedive logbook, experimental)".into(),
        metadata: freedive,
    });
    choices.sort_by(|a, b| a.label.cmp(&b.label));
    Ok(choices.serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}

const SIMPLE_CHOICES: &[(&str, &str)] = &[
    ("mares-genius", "Mares Genius / Horizon (USB cable)"),
    (
        "pelagic-veo250",
        "Oceanic Veo 250 / Veo 200 / related models",
    ),
    (
        "cressi-goa",
        "Cressi Goa / Cartesio / Neon / related models",
    ),
    ("seac-screen", "Seac Action / Screen / Tablet"),
    ("citizen-aqualand", "Citizen Aqualand"),
    ("cressi-edy", "Cressi Edy / Archimede / Tusa IQ-700"),
    (
        "cressi-leonardo",
        "Cressi Leonardo / Giotto / Newton / Drake",
    ),
    ("diverite-nitekq", "Dive Rite NiTek Q"),
    ("mclean-extreme", "McLean Extreme"),
    ("sporasub-sp2", "Sporasub SP2"),
    (
        "suunto-vyper",
        "Suunto Vyper / Spyder / Cobra / related models",
    ),
    ("tecdiving-divecomputereu", "Tecdiving DiveComputer.eu"),
    ("zeagle-n2ition3", "Zeagle N2ition 3"),
];

const MODEL_CHOICES: &[(&str, u16, &str)] = &[
    (
        "shearwater",
        2,
        "Shearwater Predator (Bluetooth classic serial port)",
    ),
    (
        "shearwater",
        3,
        "Shearwater Petrel family V1 (Bluetooth classic serial port)",
    ),
    (
        "shearwater",
        14,
        "Shearwater Perdix 3 V2 (Bluetooth classic serial port)",
    ),
    ("reefnet-sensus", 1, "ReefNet Sensus"),
    ("reefnet-sensus", 2, "ReefNet Sensus Pro"),
    ("reefnet-sensus", 3, "ReefNet Sensus Ultra"),
    ("divesystem-idive", 0x02, "DiveSystem iDive / Orca"),
    (
        "divesystem-idive",
        0x21,
        "Ratio iX3M / iDive Color / Seac Jack",
    ),
    ("pelagic-vtpro", 0x4151, "Aeris 500 AI"),
    (
        "pelagic-vtpro",
        0x4245,
        "Oceanic VT Pro / Versa Pro / Pro Plus 2 / related models",
    ),
    ("suunto-d9", 0x0e, "Suunto D9 / D6 / D4"),
    (
        "suunto-d9",
        0x10,
        "Suunto Vyper 2 / Cobra 2 / Vyper Air / Cobra 3 / HelO2",
    ),
    (
        "suunto-d9",
        0x19,
        "Suunto D4i / D6i / D9tx / DX / Novo / D4f",
    ),
];

fn base_metadata(family: &str) -> RawMetadata {
    RawMetadata {
        family: family.into(),
        model_code: None,
        serial: None,
        reference_year: None,
        parser_context: None,
    }
}
fn add_mares(choices: &mut Vec<Choice>) {
    for (family, context, label) in MEMORY_CHOICES
        .iter()
        .map(|&(model, label)| ("mares-iconhd", ParserContext::MaresMemory { model }, label))
        .chain(LEGACY_CHOICES.iter().map(|&(variant, label)| {
            (
                "mares-nemo-puck-darwin",
                ParserContext::MaresLegacy { variant },
                label,
            )
        }))
    {
        let mut metadata = base_metadata(family);
        metadata.parser_context = Some(context);
        choices.push(Choice {
            label: label.into(),
            metadata,
        });
    }
}

fn add_smart(choices: &mut Vec<Choice>) {
    use super::super::metadata::uwatec::SerialHandshake;
    for (handshake, label) in [
        (
            SerialHandshake::Required,
            "Uwatec Meridian / Mantis / Chromis cradle (with handshake)",
        ),
        (
            SerialHandshake::Skip,
            "Uwatec Meridian / Mantis / Chromis cradle (without handshake)",
        ),
    ] {
        let mut metadata = base_metadata("uwatec-smart");
        metadata.parser_context = Some(ParserContext::Uwatec {
            serial_handshake: Some(handshake),
            device_ticks: 0,
            host_unix_millis: 0,
        });
        choices.push(Choice {
            label: label.into(),
            metadata,
        });
    }
}

fn add_cochran(choices: &mut Vec<Choice>) {
    use super::super::metadata::cochran::{Cycle, Epoch, WriteHead};
    for (code, name) in [
        (0, "Commander TM"),
        (1, "Commander I"),
        (2, "Commander II"),
        (3, "EMC-14"),
        (4, "EMC-16"),
        (5, "EMC-20H"),
    ] {
        let epochs = if code < 2 {
            &[
                (Epoch::Unknown, "date unresolved"),
                (Epoch::LocalMidnight, "local 1992 epoch"),
                (Epoch::FiveHourShift, "1992 epoch +5 hours"),
            ][..]
        } else {
            &[(Epoch::Unknown, "recorded date")][..]
        };
        let heads = if code == 0 {
            &[
                (WriteHead::BigEndian16, "16-bit head"),
                (WriteHead::WordBigEndian32, "word-swapped head"),
            ][..]
        } else {
            &[(WriteHead::BigEndian16, "standard head")][..]
        };
        for &(epoch, date) in epochs {
            for &(write_head, head) in heads {
                let mut metadata = base_metadata("cochran-commander");
                metadata.model_code = Some(code);
                metadata.parser_context = Some(ParserContext::Cochran {
                    epoch,
                    write_head,
                    emc_cycle: Cycle::Raw,
                });
                choices.push(Choice {
                    label: format!("Cochran {name} ({date}, {head})"),
                    metadata,
                });
            }
        }
    }
}

fn add_aladin(choices: &mut Vec<Choice>) {
    use super::super::metadata::aladin::Route;
    for (route, name) in [
        (Route::Direct, "Uwatec Aladin (activate device transfer)"),
        (Route::Memomouse, "Uwatec Memomouse"),
    ] {
        let mut metadata = base_metadata("uwatec-aladin-memomouse");
        metadata.parser_context = Some(ParserContext::Aladin {
            route,
            device_ticks: None,
            host_unix_millis: None,
        });
        choices.push(Choice {
            label: name.into(),
            metadata,
        });
    }
}

fn add_liquivision(choices: &mut Vec<Choice>) {
    use super::super::metadata::liquivision::{ExtendedSamples, Pacing, XenCrc};
    for (extended, sample_label) in [
        (ExtendedSamples::Sixteen, "16-byte extended samples"),
        (ExtendedSamples::Eighteen, "18-byte extended samples"),
    ] {
        for (xen_crc, crc_label) in [
            (XenCrc::ExcludeTwo, "Xen CRC excludes 2 bytes"),
            (XenCrc::WholeTail, "Xen CRC includes tail"),
        ] {
            for (pacing, pacing_label) in [
                (Pacing::Burst, "burst commands"),
                (Pacing::BytePaced, "10 ms byte pacing"),
            ] {
                let mut metadata = base_metadata("liquivision-lynx");
                metadata.parser_context = Some(ParserContext::Liquivision {
                    key: None,
                    extended,
                    xen_crc,
                    pacing,
                });
                choices.push(Choice {
                    label: format!("Liquivision Xen / Xeo / Lynx / Kaon ({sample_label}; {crc_label}; {pacing_label})"),
                    metadata,
                });
            }
        }
    }
}
