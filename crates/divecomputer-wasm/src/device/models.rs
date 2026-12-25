//! Typed reconstruction of model-dependent parser inputs from saved metadata.
use super::RawMetadata;
use divecomputer::protocol::{
    cressi_edy, cressi_leonardo, registry::Family, sporasub_sp2, suunto_vyper,
};
use divecomputer::{Error, Result, dive::Dive};

pub(super) fn parse(metadata: &RawMetadata, family: Family, data: &[u8]) -> Result<Dive> {
    match family {
        Family::OceansS1 => divecomputer::protocol::oceans_s1::parse(data, 100_000),
        Family::PelagicI330R => super::i330r::parse(metadata, data),
        Family::SeacScreen => divecomputer::protocol::seac_screen::parse(
            data,
            u32::from(
                metadata
                    .model_code
                    .ok_or(Error::Unsupported("Seac backup requires modelCode"))?,
            ),
        ),
        Family::PelagicVeo250 => divecomputer::protocol::pelagic_veo250::parse(
            data,
            divecomputer::protocol::pelagic_veo250::Model::from_code(
                metadata
                    .model_code
                    .ok_or(Error::Unsupported("Veo backup requires modelCode"))?,
            )?,
        ),
        Family::PelagicVtpro => divecomputer::protocol::pelagic_vtpro::parse(
            data,
            divecomputer::protocol::pelagic_vtpro::Model::from_code(
                metadata
                    .model_code
                    .ok_or(Error::Unsupported("VT backup requires modelCode"))?,
            )?,
        ),
        Family::SuuntoD9 => divecomputer::protocol::suunto_d9::parse(
            divecomputer::protocol::suunto_d9::Model::new(
                metadata
                    .model_code
                    .and_then(|code| u8::try_from(code).ok())
                    .ok_or(Error::Unsupported("D9 backup requires an 8-bit modelCode"))?,
            )?,
            data,
        ),
        Family::CressiEdy => {
            let model = match metadata.model_code {
                Some(8) => cressi_edy::Model::Edy,
                Some(1) => cressi_edy::Model::Archimede,
                Some(5) => cressi_edy::Model::Iq700,
                _ => {
                    return Err(Error::Unsupported(
                        "Cressi Edy backup requires modelCode 1, 5 or 8",
                    ));
                }
            };
            cressi_edy::parse(model, data)
        }
        Family::CressiLeonardo => {
            let code = metadata
                .model_code
                .and_then(|code| u8::try_from(code).ok())
                .ok_or(Error::Unsupported(
                    "Cressi Leonardo backup requires an 8-bit modelCode",
                ))?;
            let serial: u32 = metadata
                .serial
                .as_ref()
                .and_then(|serial| serial.parse().ok())
                .filter(|value| *value <= 0x00ff_ffff)
                .ok_or(Error::Unsupported(
                    "Cressi Leonardo backup requires a 24-bit decimal serial",
                ))?;
            let [a, b, c, _] = serial.to_le_bytes();
            let raw = [code, a, b, c];
            cressi_leonardo::parse(&cressi_leonardo::Identity::parse(&raw)?, data)
        }
        Family::SuuntoVyper => {
            let spyder = match metadata.model_code {
                Some(1) => true,
                Some(3 | 4 | 5 | 10 | 11 | 12 | 13 | 22) => false,
                _ => {
                    return Err(Error::Unsupported(
                        "Suunto Vyper backup requires a known modelCode",
                    ));
                }
            };
            suunto_vyper::parse(spyder, data)
        }
        Family::SporasubSp2 => Ok(sporasub_sp2::parse(data)?.dive),
        _ => family.parse(data, metadata.model_code),
    }
}
