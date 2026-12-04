//! Serial picker choices derived from the compiled application routes.
use super::super::{ParserContext, RawMetadata, metadata::LegacySuuntoModel};
use divecomputer_protocol::pelagic_atom2::Model;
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
    let metadata = |family: &str| RawMetadata {
        family: family.into(),
        model_code: None,
        serial: None,
        reference_year: None,
        parser_context: None,
    };
    for (family, label) in [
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
    ] {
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
    for model in Model::all() {
        let mut metadata = metadata("pelagic-atom2");
        metadata.model_code = Some(model.code());
        choices.push(Choice {
            label: model.name().into(),
            metadata,
        });
    }
    choices.sort_by(|a, b| a.label.cmp(&b.label));
    Ok(choices.serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}
