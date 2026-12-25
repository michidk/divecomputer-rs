//! Parsing context retained with browser raw backups.
use divecomputer::protocol::pelagic_atom2;
use divecomputer::{Error, dive::Dive};
use serde::{Deserialize, Serialize};

pub(crate) mod aladin;
pub(crate) mod cobalt;
pub(crate) mod cochran;
pub(crate) mod files;
pub(crate) mod liquivision;
pub(crate) mod mares;
pub(crate) mod ostc;
pub(crate) mod solar;
pub(crate) mod uwatec;

/// Explicit format selection for Suunto devices with no wire model identification.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum LegacySuuntoModel {
    Solution,
    Eon,
}

/// Independent Atom2 logbook selection saved with every alternate record.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PelagicLogbook {
    Primary,
    I450tFreedive,
}
impl PelagicLogbook {
    pub(crate) fn protocol(self) -> pelagic_atom2::Logbook {
        match self {
            Self::Primary => pelagic_atom2::Logbook::Primary,
            Self::I450tFreedive => pelagic_atom2::Logbook::I450tFreedive,
        }
    }
}

/// Context required to interpret records that do not describe their own layout.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(tag = "family", rename_all_fields = "camelCase")]
pub(crate) enum ParserContext {
    #[serde(rename = "pelagic-atom2")]
    Pelagic { logbook: PelagicLogbook },
    #[serde(rename = "suunto-d9")]
    D9 {
        #[serde(default)]
        helo2_extra_block: bool,
        extended_gas_event: Option<bool>,
    },
    #[serde(rename = "tusa-dc-solar-link")]
    Solar {
        model: solar::Model,
        markers: solar::Markers,
        index_offset: u8,
    },
    #[serde(rename = "atomics-cobalt")]
    Cobalt {
        density_kg_m3: f64,
        short: cobalt::Short,
        log: cobalt::Logbook,
    },
    #[serde(rename = "xdeep-black")]
    Black { timing: files::Timing },
    #[serde(rename = "divesoft-freedom")]
    Divesoft {
        tail: files::PointTail,
        #[serde(default)]
        route: files::DivesoftRoute,
    },
    #[serde(rename = "liquivision-lynx")]
    Liquivision {
        key: Option<u32>,
        extended: liquivision::ExtendedSamples,
        xen_crc: liquivision::XenCrc,
        pacing: liquivision::Pacing,
    },
    #[serde(rename = "uwatec-aladin-memomouse")]
    Aladin {
        route: aladin::Route,
        device_ticks: Option<u32>,
        host_unix_millis: Option<i64>,
    },
    #[serde(rename = "cochran-commander")]
    Cochran {
        epoch: cochran::Epoch,
        write_head: cochran::WriteHead,
        #[serde(default)]
        emc_cycle: cochran::Cycle,
    },
    #[serde(rename = "mares-iconhd")]
    MaresMemory { model: mares::MemoryModel },
    #[serde(rename = "mares-nemo-puck-darwin")]
    MaresLegacy { variant: mares::LegacyVariant },
    #[serde(rename = "hw-ostc-legacy")]
    OstcLegacy {
        #[serde(default)]
        options: ostc::Options,
    },
    #[serde(rename = "hw-ostc3")]
    Ostc {
        generation: ostc::Generation,
        #[serde(default)]
        options: ostc::Options,
        pre_093_extra_subtract: Option<bool>,
    },
    #[serde(rename = "reefnet-sensus")]
    Sensus {
        firmware: u8,
        device_seconds: u32,
        host_unix_millis: i64,
    },
    #[serde(rename = "cressi-goa")]
    Goa { identity: [u8; 11] },
    #[serde(rename = "suunto-solution-eon")]
    SuuntoLegacy { model: LegacySuuntoModel },
    #[serde(rename = "divesystem-idive")]
    Idive { firmware: u32 },
    #[serde(rename = "uwatec-smart")]
    Uwatec {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        serial_handshake: Option<uwatec::SerialHandshake>,
        device_ticks: u32,
        host_unix_millis: i64,
    },
}
impl ParserContext {
    pub(super) fn family(self) -> &'static str {
        match self {
            Self::Pelagic { .. } => "pelagic-atom2",
            Self::D9 { .. } => "suunto-d9",
            Self::Solar { .. } => "tusa-dc-solar-link",
            Self::Cobalt { .. } => "atomics-cobalt",
            Self::Black { .. } => "xdeep-black",
            Self::Divesoft { .. } => "divesoft-freedom",
            Self::Liquivision { .. } => "liquivision-lynx",
            Self::Aladin { .. } => "uwatec-aladin-memomouse",
            Self::Cochran { .. } => "cochran-commander",
            Self::MaresMemory { .. } => "mares-iconhd",
            Self::MaresLegacy { .. } => "mares-nemo-puck-darwin",
            Self::OstcLegacy { .. } => "hw-ostc-legacy",
            Self::Ostc { .. } => "hw-ostc3",
            Self::Sensus { .. } => "reefnet-sensus",
            Self::Goa { .. } => "cressi-goa",
            Self::SuuntoLegacy { .. } => "suunto-solution-eon",
            Self::Idive { .. } => "divesystem-idive",
            Self::Uwatec { .. } => "uwatec-smart",
        }
    }
    fn parse(self, data: &[u8], metadata: &RawMetadata) -> divecomputer::Result<Dive> {
        Ok(match self {
            Self::Pelagic {
                logbook: PelagicLogbook::I450tFreedive,
            } => {
                if metadata.model_code != Some(0x4641) {
                    return Err(Error::Unsupported(
                        "i450T freedive context requires modelCode 4641",
                    ));
                }
                pelagic_atom2::parse_i450t_freedive(data)?
            }
            Self::Pelagic {
                logbook: PelagicLogbook::Primary,
            } => parse_pelagic(metadata, data)?,
            Self::D9 {
                helo2_extra_block,
                extended_gas_event,
            } => parse_d9(metadata, data, helo2_extra_block, extended_gas_event)?,
            Self::Solar { model, markers, .. } => {
                divecomputer::protocol::tusa_dc_solar_link::parse(
                    data,
                    model.protocol(),
                    markers.protocol(),
                )?
            }
            Self::Cobalt { density_kg_m3, .. } => divecomputer::protocol::atomics_cobalt::parse(
                data,
                &divecomputer::protocol::atomics_cobalt::Context::new(density_kg_m3)?,
            )?,
            Self::Black { timing } => files::parse_black(data, timing)?,
            Self::Divesoft { tail, route } => {
                files::parse_divesoft(data, tail, route, metadata.model_code)?
            }
            Self::Liquivision {
                key,
                extended,
                xen_crc,
                ..
            } => liquivision::parse_saved(data, metadata.model_code, key, extended, xen_crc)?,
            Self::Aladin {
                device_ticks,
                host_unix_millis,
                ..
            } => aladin::parse_saved(data, device_ticks, host_unix_millis)?,
            Self::Cochran {
                epoch,
                write_head,
                emc_cycle,
            } => divecomputer::protocol::cochran_commander::parse(
                data,
                &cochran::context(metadata.model_code, epoch, write_head, emc_cycle)?,
            )?,
            Self::MaresMemory { model } => divecomputer::protocol::mares_iconhd::parse(
                data,
                &divecomputer::protocol::mares_iconhd::Context::new(model.protocol()),
            )?,
            Self::MaresLegacy { variant } => divecomputer::protocol::mares_nemo_puck_darwin::parse(
                data,
                divecomputer::protocol::mares_nemo_puck_darwin::Context::new(
                    variant.protocol(),
                    metadata
                        .model_code
                        .and_then(|code| u8::try_from(code).ok())
                        .ok_or(Error::Unsupported(
                            "Legacy Mares backup requires an 8-bit modelCode",
                        ))?,
                ),
            )?,
            Self::OstcLegacy { options } => {
                divecomputer::protocol::hw_ostc_legacy::parse(data, options.protocol())?
            }
            Self::Ostc {
                generation,
                options,
                ..
            } => divecomputer::protocol::hw_ostc3::parse_with_options(
                generation.log(),
                data,
                options.protocol(),
            )?,
            Self::Sensus {
                firmware,
                device_seconds,
                host_unix_millis,
            } => super::contexts::parse_sensus(
                metadata,
                firmware,
                device_seconds,
                host_unix_millis,
                data,
            )?,
            Self::Goa { identity } => super::contexts::parse_goa(&identity, data)?,
            Self::SuuntoLegacy { model } => parse_legacy_suunto(model, data)?,
            Self::Idive { firmware } => parse_idive(metadata, firmware, data)?,
            Self::Uwatec {
                device_ticks,
                host_unix_millis,
                ..
            } => uwatec::parse(metadata, device_ticks, host_unix_millis, data)?,
        })
    }
}

/// Protocol and device context saved with raw records.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawMetadata {
    pub(crate) family: String,
    pub(crate) model_code: Option<u16>,
    pub(crate) serial: Option<String>,
    pub(crate) reference_year: Option<i16>,
    #[serde(default)]
    pub(crate) parser_context: Option<ParserContext>,
}

impl RawMetadata {
    pub(crate) fn parse(&self, data: &[u8]) -> divecomputer::Result<Dive> {
        let family = self.checked_family()?;
        let mut dive = if let Some(context) = self.parser_context {
            context.parse(data, self)?
        } else if self.family == "pelagic-atom2" {
            parse_pelagic(self, data)?
        } else {
            super::models::parse(self, family, data)?
        };
        self.apply_serial(&mut dive)?;
        Ok(dive)
    }

    pub(crate) fn parse_many(&self, data: &[u8]) -> divecomputer::Result<Vec<Dive>> {
        if self.family != "garmin-descent" {
            return Ok(vec![self.parse(data)?]);
        }
        self.checked_family()?;
        let mut dives = divecomputer::protocol::garmin_descent::parse_dives(data, 4096)?;
        for dive in &mut dives {
            self.apply_serial(dive)?;
        }
        Ok(dives)
    }

    fn checked_family(&self) -> divecomputer::Result<divecomputer::protocol::registry::Family> {
        let family = divecomputer::protocol::registry::Family::from_id(&self.family)?;
        if self
            .parser_context
            .as_ref()
            .is_some_and(|context| context.family() != self.family)
        {
            return Err(Error::Protocol(
                "parserContext conflicts with backup family".into(),
            ));
        }
        Ok(family)
    }

    fn apply_serial(&self, dive: &mut Dive) -> divecomputer::Result<()> {
        if let Some(serial) = &self.serial {
            if serial.is_empty()
                || dive.device.serial.as_ref().is_some_and(|recorded| {
                    recorded != serial
                        && !(recorded.bytes().all(|b| b.is_ascii_digit())
                            && serial.bytes().all(|b| b.is_ascii_digit())
                            && recorded.trim_start_matches('0') == serial.trim_start_matches('0'))
                })
            {
                return Err(Error::Protocol(
                    "backup serial conflicts with record identity".into(),
                ));
            }
            dive.device.serial = Some(serial.clone());
        }
        Ok(())
    }
}

fn parse_d9(
    metadata: &RawMetadata,
    data: &[u8],
    helo2_extra_block: bool,
    extended_gas_event: Option<bool>,
) -> divecomputer::Result<Dive> {
    let code = metadata
        .model_code
        .and_then(|code| u8::try_from(code).ok())
        .ok_or(Error::Unsupported("D9 backup requires an 8-bit modelCode"))?;
    divecomputer::protocol::suunto_d9::parse_with_options(
        divecomputer::protocol::suunto_d9::Model::new(code)?,
        data,
        divecomputer::protocol::suunto_d9::ParseOptions {
            helo2_extra_block,
            extended_gas_event,
        },
    )
}

fn parse_idive(metadata: &RawMetadata, firmware: u32, data: &[u8]) -> divecomputer::Result<Dive> {
    let identity = divecomputer::protocol::divesystem_idive::Identity::new(
        metadata
            .model_code
            .ok_or(Error::Unsupported("Ratio backups require modelCode"))?,
        firmware,
        metadata
            .serial
            .as_deref()
            .and_then(|s| s.parse().ok())
            .ok_or(Error::Unsupported("Ratio backups require a decimal serial"))?,
    )?;
    divecomputer::protocol::divesystem_idive::parse(data, &identity)
}

fn parse_legacy_suunto(model: LegacySuuntoModel, data: &[u8]) -> divecomputer::Result<Dive> {
    use divecomputer::protocol::suunto_solution_eon::{Model, parse};
    parse(
        match model {
            LegacySuuntoModel::Solution => Model::Solution,
            LegacySuuntoModel::Eon => Model::Eon,
        },
        data,
    )
}

fn parse_pelagic(metadata: &RawMetadata, data: &[u8]) -> divecomputer::Result<Dive> {
    let model = metadata
        .model_code
        .ok_or(Error::Unsupported("Pelagic records require modelCode"))?;
    let year = metadata
        .reference_year
        .ok_or(Error::Unsupported("Pelagic records require referenceYear"))?;
    pelagic_atom2::parse_with_year(data, pelagic_atom2::Model::from_code(model)?, year)
}
