//! Download, parse and export dive computer logs through one Rust crate.
//!
//! Implements the [Dive Computer Protocols](https://michidk.github.io/divecomputer-rs/)
//! specification. The shared model and codecs are always available. Protocol families,
//! concrete transports and export are selected by features; only `shearwater` is
//! enabled by default. Parsing and export are `no_std` with `alloc`; concrete
//! transports enable `std` and their platform APIs. UDDF conversion also requires `std`.
//!
//! See the [application guide](https://github.com/michidk/divecomputer-rs/tree/main/crates/divecomputer)
//! for feature selection, saved-log parsing and browser configuration.

#![cfg_attr(not(feature = "std"), no_std)]
// The sole scoped unsafe exception is the native RFCOMM platform address adapter.
#![deny(unsafe_code)]

extern crate alloc;
#[cfg(test)]
extern crate self as divecomputer;

pub mod bytes;
pub mod checksum;
// Shared by family modules only, so unused when few families are compiled.
#[cfg_attr(not(feature = "all-protocols"), allow(dead_code))]
mod civil;
pub mod cobs;
pub mod dive;
#[cfg_attr(not(feature = "all-protocols"), allow(dead_code))]
mod download;
mod error;
#[cfg(feature = "export")]
pub mod export;
pub mod frame;
pub mod irda;
pub mod protocol;
pub mod ring;
pub mod slip;
pub mod transport;
pub mod units;

pub use dive::{Dive, RawDive};
pub use download::DownloadOutcome;
pub use error::{Error, Result};
pub use protocol::registry;

#[cfg(test)]
mod test_support;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
#[cfg(doctest)]
#[doc = include_str!("core.md")]
struct CoreGuideDoctests;
