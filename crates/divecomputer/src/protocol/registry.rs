//! Compiled family registry and typed parser dispatch.
#[cfg(feature = "xdeep-black")]
use alloc::vec::Vec;

use crate::{Error, Result, dive::Dive};

// One declaration keeps feature gates, backup IDs and typed dispatch in agreement.
macro_rules! protocols {
    ($data:ident; $( $feature:literal, $variant:ident, $id:literal $(, ($context:ident: $context_type:ty))? => $parse:expr; )*) => {
        /// A compiled family. Registration does not attest model/transport parity.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum Family { $( #[doc = concat!("Specification family `", $id, "`.")] #[cfg(feature = $feature)] $variant, )* }
        impl Family {
            /// Stable identifier saved alongside raw records.
            #[must_use]
            pub const fn id(self) -> &'static str { match self { $( #[cfg(feature = $feature)] Self::$variant => $id, )* } }
            /// Looks up a compiled family.
            ///
            /// # Errors
            /// Rejects unknown identifiers and disabled features.
            pub fn from_id(id: &str) -> Result<Self> { match id { $( #[cfg(feature = $feature)] $id => Ok(Self::$variant), )* _ => Err(Error::Unsupported("unknown or disabled protocol family")), } }
        }
        /// A parser with required model, identity, clock and interpretation context.
        #[non_exhaustive]
        pub enum Parser { $( #[doc = concat!("Context for `", $id, "`; see its module for units and policies.")] #[cfg(feature = $feature)] $variant $(($context_type))?, )* }
        impl Parser {
            /// Identifies this parser's protocol family.
            #[must_use]
            pub const fn family(&self) -> Family { match self { $( #[cfg(feature = $feature)] Self::$variant $(($context))? => { $( let _ = $context; )? Family::$variant }, )* #[cfg(not(any($(feature = $feature),*)))] _ => match *self {}, } }
            /// Parses bytes with this parser's complete context.
            ///
            /// # Errors
            /// Propagates family-specific validation and unsupported-layout errors.
            pub fn parse(self, $data: &[u8]) -> Result<Dive> { let _ = $data; match self { $( #[cfg(feature = $feature)] Self::$variant $(($context))? => $parse, )* } }
        }
    };
}
protocols! { data;
    "atomics-cobalt", AtomicsCobalt, "atomics-cobalt", (context: crate::protocol::atomics_cobalt::Context) => crate::protocol::atomics_cobalt::parse(data,&context);
    "citizen-aqualand", CitizenAqualand, "citizen-aqualand" => crate::protocol::citizen_aqualand::parse(data);
    "cochran-commander", CochranCommander, "cochran-commander", (context: crate::protocol::cochran_commander::Context) => crate::protocol::cochran_commander::parse(data,&context);
    "cressi-edy", CressiEdy, "cressi-edy", (context: crate::protocol::cressi_edy::Model) => crate::protocol::cressi_edy::parse(context,data);
    "cressi-goa", CressiGoa, "cressi-goa", (context: (crate::protocol::cressi_goa::Identity,crate::protocol::cressi_goa::Entry)) => crate::protocol::cressi_goa::parse(&crate::protocol::cressi_goa::Record::new(&context.0,context.1,data.to_vec())?);
    "cressi-leonardo", CressiLeonardo, "cressi-leonardo", (context: crate::protocol::cressi_leonardo::Identity) => crate::protocol::cressi_leonardo::parse(&context,data);
    "deepblu-cosmiq", DeepbluCosmiq, "deepblu-cosmiq" => crate::protocol::deepblu_cosmiq::parse(data);
    "deepsix-excursion", DeepsixExcursion, "deepsix-excursion" => crate::protocol::deepsix_excursion::parse(data);
    "diverite-nitekq", DiveriteNitekq, "diverite-nitekq" => crate::protocol::diverite_nitekq::parse(data);
    "divesoft-freedom", DivesoftFreedom, "divesoft-freedom", (context: crate::protocol::divesoft_freedom::PointTail) => crate::protocol::divesoft_freedom::parse(data,context);
    "divesystem-idive", DivesystemIdive, "divesystem-idive", (context: crate::protocol::divesystem_idive::Identity) => crate::protocol::divesystem_idive::parse(data,&context);
    "garmin-descent", GarminDescent, "garmin-descent" => crate::protocol::garmin_descent::parse(data);
    "halcyon-symbios", HalcyonSymbios, "halcyon-symbios" => crate::protocol::halcyon_symbios::parse(data);
    "hw-ostc-legacy", HwOstcLegacy, "hw-ostc-legacy", (context: crate::protocol::hw_ostc_legacy::ParseOptions) => crate::protocol::hw_ostc_legacy::parse(data,context);
    "hw-ostc3", HwOstc3, "hw-ostc3", (context: (crate::protocol::hw_ostc3::LogFamily,crate::protocol::hw_ostc3::ParseOptions)) => crate::protocol::hw_ostc3::parse_with_options(context.0,data,context.1);
    "liquivision-lynx", LiquivisionLynx, "liquivision-lynx", (context: crate::protocol::liquivision_lynx::Context) => crate::protocol::liquivision_lynx::parse(data,&context);
    "mares-genius", MaresGenius, "mares-genius" => crate::protocol::mares_genius::parse_record(data);
    "mares-iconhd", MaresIconhd, "mares-iconhd", (context: crate::protocol::mares_iconhd::Context) => crate::protocol::mares_iconhd::parse(data,&context);
    "mares-nemo-puck-darwin", MaresNemoPuckDarwin, "mares-nemo-puck-darwin", (context: crate::protocol::mares_nemo_puck_darwin::Context) => crate::protocol::mares_nemo_puck_darwin::parse(data,context);
    "mclean-extreme", McleanExtreme, "mclean-extreme" => crate::protocol::mclean_extreme::parse(data);
    "oceans-s1", OceansS1, "oceans-s1", (context: usize) => crate::protocol::oceans_s1::parse(data,context);
    "pelagic-atom2", PelagicAtom2, "pelagic-atom2", (context: (crate::protocol::pelagic_atom2::Model,i16)) => crate::protocol::pelagic_atom2::parse_with_year(data,context.0,context.1);
    "pelagic-i330r", PelagicI330R, "pelagic-i330r", (context: crate::protocol::pelagic_i330r::Model) => crate::protocol::pelagic_i330r::parse(data,context);
    "pelagic-veo250", PelagicVeo250, "pelagic-veo250", (context: crate::protocol::pelagic_veo250::Model) => crate::protocol::pelagic_veo250::parse(data,context);
    "pelagic-vtpro", PelagicVtpro, "pelagic-vtpro", (context: crate::protocol::pelagic_vtpro::Model) => crate::protocol::pelagic_vtpro::parse(data,context);
    "reefnet-sensus", ReefnetSensus, "reefnet-sensus", (context: crate::protocol::reefnet_sensus::ParseOptions) => crate::protocol::reefnet_sensus::parse(data,&context);
    "seac-screen", SeacScreen, "seac-screen", (context: u32) => crate::protocol::seac_screen::parse(data,context);
    "shearwater", Shearwater, "shearwater" => crate::protocol::shearwater::parse(data);
    "sporasub-sp2", SporasubSp2, "sporasub-sp2" => crate::protocol::sporasub_sp2::parse(data).map(|parsed|parsed.dive);
    "suunto-d9", SuuntoD9, "suunto-d9", (context: (crate::protocol::suunto_d9::Model,crate::protocol::suunto_d9::ParseOptions)) => crate::protocol::suunto_d9::parse_with_options(context.0,data,context.1);
    "suunto-eonsteel", SuuntoEonSteel, "suunto-eonsteel" => crate::protocol::suunto_eonsteel::parse(data);
    "suunto-solution-eon", SuuntoSolutionEon, "suunto-solution-eon", (context: crate::protocol::suunto_solution_eon::Model) => crate::protocol::suunto_solution_eon::parse(context,data);
    "suunto-vyper", SuuntoVyper, "suunto-vyper", (context: bool) => crate::protocol::suunto_vyper::parse(context,data);
    "tecdiving-divecomputereu", TecdivingDivecomputereu, "tecdiving-divecomputereu" => crate::protocol::tecdiving_divecomputereu::parse(data);
    "tusa-dc-solar-link", TusaDcSolarLink, "tusa-dc-solar-link", (context: (crate::protocol::tusa_dc_solar_link::Model,crate::protocol::tusa_dc_solar_link::Markers)) => crate::protocol::tusa_dc_solar_link::parse(data,context.0,context.1);
    "uwatec-aladin-memomouse", UwatecAladinMemomouse, "uwatec-aladin-memomouse", (context: crate::protocol::uwatec_aladin_memomouse::ClockCorrelation) => crate::protocol::uwatec_aladin_memomouse::parse(data,context);
    "uwatec-smart", UwatecSmart, "uwatec-smart", (context: (crate::protocol::uwatec_smart::Model,crate::protocol::uwatec_smart::ParseOptions)) => crate::protocol::uwatec_smart::parse(data,context.0,context.1).map(|parsed|parsed.dive);
    "xdeep-black", XdeepBlack, "xdeep-black", (context: (Vec<u8>,crate::protocol::xdeep_black::Timing)) => crate::protocol::xdeep_black::parse(&context.0,data,context.1);
    "zeagle-n2ition3", ZeagleN2Ition3, "zeagle-n2ition3" => crate::protocol::zeagle_n2ition3::parse(data);
}
impl Family {
    /// Parses records requiring no additional context, or Pelagic records with a model.
    /// Use [`Parser`] for explicit model, clock, identity and disputed-layout choices.
    ///
    /// # Errors
    /// Rejects missing context, malformed records and unsupported variants.
    pub fn parse(self, data: &[u8], model: Option<u16>) -> Result<Dive> {
        let _ = (data, model);
        match self {
            #[cfg(feature = "shearwater")]
            Self::Shearwater => crate::protocol::shearwater::parse(data),
            #[cfg(feature = "suunto-eonsteel")]
            Self::SuuntoEonSteel => crate::protocol::suunto_eonsteel::parse(data),
            #[cfg(feature = "deepblu-cosmiq")]
            Self::DeepbluCosmiq => crate::protocol::deepblu_cosmiq::parse(data),
            #[cfg(feature = "deepsix-excursion")]
            Self::DeepsixExcursion => crate::protocol::deepsix_excursion::parse(data),
            #[cfg(feature = "halcyon-symbios")]
            Self::HalcyonSymbios => crate::protocol::halcyon_symbios::parse(data),
            #[cfg(feature = "citizen-aqualand")]
            Self::CitizenAqualand => crate::protocol::citizen_aqualand::parse(data),
            #[cfg(feature = "diverite-nitekq")]
            Self::DiveriteNitekq => crate::protocol::diverite_nitekq::parse(data),
            #[cfg(feature = "mclean-extreme")]
            Self::McleanExtreme => crate::protocol::mclean_extreme::parse(data),
            #[cfg(feature = "tecdiving-divecomputereu")]
            Self::TecdivingDivecomputereu => crate::protocol::tecdiving_divecomputereu::parse(data),
            #[cfg(feature = "zeagle-n2ition3")]
            Self::ZeagleN2Ition3 => crate::protocol::zeagle_n2ition3::parse(data),
            #[cfg(feature = "garmin-descent")]
            Self::GarminDescent => crate::protocol::garmin_descent::parse(data),
            #[cfg(feature = "mares-genius")]
            Self::MaresGenius => crate::protocol::mares_genius::parse_record(data),
            #[cfg(feature = "pelagic-atom2")]
            Self::PelagicAtom2 => crate::protocol::pelagic_atom2::parse(
                data,
                crate::protocol::pelagic_atom2::Model::from_code(
                    model.ok_or(Error::Unsupported("Pelagic records require modelCode"))?,
                )?,
            ),
            #[allow(unreachable_patterns)]
            _ => Err(Error::Unsupported(
                "this family requires a typed registry::Parser context",
            )),
        }
    }
}

/// A BLE carriage for which a compiled driver exists. This is not a hardware attestation.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct BleProfile {
    /// The protocol family selected after service discovery.
    pub family: Family,
    /// Primary service UUID required in browser permissions.
    pub service: &'static str,
    /// Known characteristic IDs, or property-based discovery where IDs are unknown.
    pub roles: BleRoles,
}

/// How a host locates the protocol's GATT characteristics.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum BleRoles {
    /// Garmin multi-link GFDI, using one exact pair from its documented UUID list.
    /// Register the GFDI service before passing the link to the download session.
    Multilink,
    /// Explicit host-write and device-notification UUIDs, using writes with response.
    Known {
        /// Host-to-device characteristic.
        write: &'static str,
        /// Device-to-host notification characteristic.
        notify: &'static str,
    },
    /// Discover a unique writable and unique notifying/indicating characteristic.
    Discover {
        /// Conservative host write limit in bytes, independent of notification size.
        max_write_len: usize,
    },
    /// Command/notification channel with a second session-control notification channel.
    Auxiliary {
        /// Command characteristic, written with response.
        write: &'static str,
        /// Main device response notifications.
        notify: &'static str,
        /// Control writes without response, also subscribed for response notifications.
        control: &'static str,
    },
    /// Separate data and credit channels. The host must subscribe to credits first.
    Credits {
        /// Host UART writes, without response.
        data_write: &'static str,
        /// Device UART notifications.
        data_notify: &'static str,
        /// Acknowledged host credit grants.
        credit_write: &'static str,
        /// Device credit indications or notifications.
        credit_notify: &'static str,
    },
}

/// Known BLE carriages of compiled drivers, with their documented role policies.
pub const BLE_PROFILES: &[BleProfile] = &[
    #[cfg(feature = "mclean-extreme")]
    BleProfile {
        family: Family::McleanExtreme,
        service: "49535343-fe7d-4ae5-8fa9-9fafd205e455",
        roles: BleRoles::Known {
            write: "49535343-8841-43f4-a8d4-ecbe34729bb3",
            notify: "49535343-1e4d-4bd9-ba61-23c647249616",
        },
    },
    #[cfg(feature = "tusa-dc-solar-link")]
    BleProfile {
        family: Family::TusaDcSolarLink,
        service: "c4acde54-23a2-4008-99ae-8c4297647a12",
        roles: BleRoles::Auxiliary {
            write: "c4acde54-23a2-4008-99ae-8c4297647a14",
            notify: "c4acde54-23a2-4008-99ae-8c4297647a13",
            control: "c4acde54-23a2-4008-99ae-8c4297647a15",
        },
    },
    #[cfg(feature = "hw-ostc3")]
    BleProfile {
        family: Family::HwOstc3,
        service: "0000fefb-0000-1000-8000-00805f9b34fb",
        roles: BleRoles::Credits {
            data_write: "00000001-0000-1000-8000-008025000000",
            data_notify: "00000002-0000-1000-8000-008025000000",
            credit_write: "00000003-0000-1000-8000-008025000000",
            credit_notify: "00000004-0000-1000-8000-008025000000",
        },
    },
    #[cfg(feature = "hw-ostc3")]
    BleProfile {
        family: Family::HwOstc3,
        service: "2456e1b9-26e2-8f83-e744-f34f01e9d701",
        roles: BleRoles::Credits {
            data_write: "2456e1b9-26e2-8f83-e744-f34f01e9d703",
            data_notify: "2456e1b9-26e2-8f83-e744-f34f01e9d703",
            credit_write: "2456e1b9-26e2-8f83-e744-f34f01e9d704",
            credit_notify: "2456e1b9-26e2-8f83-e744-f34f01e9d704",
        },
    },
    #[cfg(feature = "shearwater")]
    BleProfile {
        family: Family::Shearwater,
        service: crate::protocol::shearwater::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::shearwater::CHARACTERISTIC_UUID,
            notify: crate::protocol::shearwater::CHARACTERISTIC_UUID,
        },
    },
    #[cfg(feature = "pelagic-atom2")]
    BleProfile {
        family: Family::PelagicAtom2,
        service: crate::protocol::pelagic_atom2::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::pelagic_atom2::WRITE_UUID,
            notify: crate::protocol::pelagic_atom2::NOTIFY_UUID,
        },
    },
    #[cfg(feature = "pelagic-atom2")]
    BleProfile {
        family: Family::PelagicAtom2,
        service: crate::protocol::pelagic_atom2::VTX_SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::pelagic_atom2::VTX_WRITE_UUID,
            notify: crate::protocol::pelagic_atom2::VTX_NOTIFY_UUID,
        },
    },
    #[cfg(feature = "suunto-eonsteel")]
    BleProfile {
        family: Family::SuuntoEonSteel,
        service: crate::protocol::suunto_eonsteel::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::suunto_eonsteel::WRITE_UUID,
            notify: crate::protocol::suunto_eonsteel::NOTIFY_UUID,
        },
    },
    #[cfg(feature = "halcyon-symbios")]
    BleProfile {
        family: Family::HalcyonSymbios,
        service: crate::protocol::halcyon_symbios::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::halcyon_symbios::WRITE_UUID,
            notify: crate::protocol::halcyon_symbios::NOTIFY_UUID,
        },
    },
    #[cfg(feature = "divesystem-idive")]
    BleProfile {
        family: Family::DivesystemIdive,
        service: crate::protocol::divesystem_idive::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::divesystem_idive::WRITE_UUID,
            notify: crate::protocol::divesystem_idive::NOTIFY_UUID,
        },
    },
    #[cfg(feature = "uwatec-smart")]
    BleProfile {
        family: Family::UwatecSmart,
        service: crate::protocol::uwatec_smart::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::uwatec_smart::WRITE_UUID,
            notify: crate::protocol::uwatec_smart::NOTIFY_UUID,
        },
    },
    #[cfg(feature = "mares-genius")]
    BleProfile {
        family: Family::MaresGenius,
        service: crate::protocol::mares_iconhd::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::mares_iconhd::WRITE_UUID,
            notify: crate::protocol::mares_iconhd::NOTIFY_UUID,
        },
    },
    #[cfg(feature = "garmin-descent")]
    BleProfile {
        family: Family::GarminDescent,
        service: "6a4e2800-667b-11e3-949a-0800200c9a66",
        roles: BleRoles::Multilink,
    },
    #[cfg(feature = "garmin-descent")]
    BleProfile {
        family: Family::GarminDescent,
        service: "9b012401-bc30-ce9a-e111-0f67e491abde",
        roles: BleRoles::Known {
            write: "df334c80-e6a7-d082-274d-78fc66f85e16",
            notify: "4acbcd28-7425-868e-f447-915c8f00d0cb",
        },
    },
    #[cfg(feature = "garmin-descent")]
    BleProfile {
        family: Family::GarminDescent,
        service: "6a4e2401-667b-11e3-949a-0800200c9a66",
        roles: BleRoles::Known {
            write: "6a4e4c80-667b-11e3-949a-0800200c9a66",
            notify: "6a4ecd28-667b-11e3-949a-0800200c9a66",
        },
    },
    #[cfg(feature = "garmin-descent")]
    BleProfile {
        family: Family::GarminDescent,
        service: "6a4e8022-667b-11e3-949a-0800200c9a66",
        roles: BleRoles::Known {
            write: "6a4e4c80-667b-11e3-949a-0800200c9a66",
            notify: "6a4ecd28-667b-11e3-949a-0800200c9a66",
        },
    },
    #[cfg(feature = "pelagic-i330r")]
    BleProfile {
        family: Family::PelagicI330R,
        service: crate::protocol::pelagic_i330r::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::pelagic_i330r::WRITE_UUID,
            notify: crate::protocol::pelagic_i330r::NOTIFY_UUID,
        },
    },
    #[cfg(feature = "seac-screen")]
    BleProfile {
        family: Family::SeacScreen,
        service: crate::protocol::seac_screen::SERVICE_UUID,
        roles: BleRoles::Discover { max_write_len: 244 },
    },
    #[cfg(feature = "divesoft-freedom")]
    BleProfile {
        family: Family::DivesoftFreedom,
        service: "0000fcef-0000-1000-8000-00805f9b34fb",
        roles: BleRoles::Discover { max_write_len: 244 },
    },
    #[cfg(feature = "cressi-goa")]
    BleProfile {
        family: Family::CressiGoa,
        service: "6e400001-b5a3-f393-e0a9-e50e24dc10b8",
        roles: BleRoles::Discover { max_write_len: 244 },
    },
    #[cfg(feature = "mares-iconhd")]
    BleProfile {
        family: Family::MaresIconhd,
        service: crate::protocol::mares_iconhd::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::mares_iconhd::WRITE_UUID,
            notify: crate::protocol::mares_iconhd::NOTIFY_UUID,
        },
    },
    #[cfg(feature = "deepblu-cosmiq")]
    BleProfile {
        family: Family::DeepbluCosmiq,
        service: crate::protocol::deepblu_cosmiq::SERVICE_UUID,
        roles: BleRoles::Discover { max_write_len: 20 },
    },
    #[cfg(feature = "deepsix-excursion")]
    BleProfile {
        family: Family::DeepsixExcursion,
        service: crate::protocol::deepsix_excursion::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::deepsix_excursion::CHARACTERISTIC_UUID,
            notify: crate::protocol::deepsix_excursion::CHARACTERISTIC_UUID,
        },
    },
    #[cfg(feature = "oceans-s1")]
    BleProfile {
        family: Family::OceansS1,
        service: crate::protocol::oceans_s1::SERVICE_UUID,
        roles: BleRoles::Known {
            write: crate::protocol::oceans_s1::WRITE_UUID,
            notify: crate::protocol::oceans_s1::NOTIFY_UUID,
        },
    },
];
