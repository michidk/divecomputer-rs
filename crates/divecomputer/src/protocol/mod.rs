//! Dive computer download protocols, one module per protocol family.
//!
//! Each module implements one family document of the
//! [Dive Computer Protocols](https://michidk.github.io/divecomputer-rs/) specification and
//! is behind a Cargo feature of the same name. Protocols are generic over the transport
//! traits in [`crate::transport`].

// Parsers and writers populate optional model fields as validated values arrive.
#![allow(clippy::field_reassign_with_default)]

pub mod registry;

#[cfg(feature = "mares-genius")]
pub mod mares_genius;
#[cfg(feature = "mares-iconhd")]
pub mod mares_iconhd;
#[cfg(feature = "mares-nemo-puck-darwin")]
pub mod mares_nemo_puck_darwin;
#[cfg(feature = "pelagic-i330r")]
pub mod pelagic_i330r;
#[cfg(feature = "pelagic-veo250")]
pub mod pelagic_veo250;
#[cfg(feature = "pelagic-vtpro")]
pub mod pelagic_vtpro;
#[cfg(feature = "sporasub-sp2")]
pub mod sporasub_sp2;
#[cfg(feature = "suunto-d9")]
pub mod suunto_d9;
#[cfg(feature = "suunto-solution-eon")]
pub mod suunto_solution_eon;
#[cfg(feature = "suunto-vyper")]
pub mod suunto_vyper;

#[cfg(feature = "cressi-edy")]
pub mod cressi_edy;
#[cfg(feature = "cressi-goa")]
pub mod cressi_goa;
#[cfg(feature = "cressi-leonardo")]
pub mod cressi_leonardo;

#[cfg(feature = "deepblu-cosmiq")]
pub mod deepblu_cosmiq;
#[cfg(feature = "divesystem-idive")]
pub mod divesystem_idive;
#[cfg(feature = "uwatec-smart")]
pub mod uwatec_smart;

#[cfg(feature = "pelagic-atom2")]
pub mod pelagic_atom2;
#[cfg(feature = "suunto-eonsteel")]
pub mod suunto_eonsteel;

#[cfg(feature = "shearwater")]
pub mod shearwater;

#[cfg(feature = "atomics-cobalt")]
pub mod atomics_cobalt;
#[cfg(feature = "cochran-commander")]
pub mod cochran_commander;
#[cfg(feature = "deepsix-excursion")]
pub mod deepsix_excursion;
#[cfg(feature = "halcyon-symbios")]
pub mod halcyon_symbios;
#[cfg(feature = "liquivision-lynx")]
pub mod liquivision_lynx;
#[cfg(feature = "seac-screen")]
pub mod seac_screen;

#[cfg(feature = "diverite-nitekq")]
pub mod diverite_nitekq;
#[cfg(feature = "hw-ostc3")]
pub mod hw_ostc3;
#[cfg(feature = "hw-ostc-legacy")]
pub mod hw_ostc_legacy;
#[cfg(feature = "reefnet-sensus")]
pub mod reefnet_sensus;

#[cfg(feature = "citizen-aqualand")]
pub mod citizen_aqualand;

#[cfg(feature = "mclean-extreme")]
pub mod mclean_extreme;

#[cfg(feature = "tecdiving-divecomputereu")]
pub mod tecdiving_divecomputereu;

#[cfg(feature = "oceans-s1")]
pub mod oceans_s1;

#[cfg(feature = "xdeep-black")]
pub mod xdeep_black;

#[cfg(feature = "zeagle-n2ition3")]
pub mod zeagle_n2ition3;

#[cfg(feature = "tusa-dc-solar-link")]
pub mod tusa_dc_solar_link;

#[cfg(feature = "uwatec-aladin-memomouse")]
pub mod uwatec_aladin_memomouse;

#[cfg(feature = "divesoft-freedom")]
pub mod divesoft_freedom;

#[cfg(feature = "garmin-descent")]
pub mod garmin_descent;
