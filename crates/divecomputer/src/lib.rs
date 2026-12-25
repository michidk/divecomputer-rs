//! One entry point for downloading, parsing and exporting dive computer logs.
//!
//! Implements the [Dive Computer Protocols](https://michidk.github.io/divecomputer-rs/)
//! specification through shared crates, without duplicating protocol code.
//!
//! The default feature enables Shearwater parsing and download sessions with
//! caller-supplied transport traits. Other families use their specification names
//! as features; `all-protocols` selects every implemented family. No OS backend is
//! enabled by default. `ble`, `serial`, `usb` and `hid` select native and browser
//! adapters according to the build target. `files` enables file access, and
//! `export` provides DiveJSON conversion and writing.
//!
//! Parsing and export remain `no_std` with `alloc`. Concrete backends require
//! their platform APIs; native BLE also requires a Tokio runtime. Browser builds
//! with backends must set `--cfg=web_sys_unstable_apis` in the application's
//! configuration, since a dependency's Cargo configuration is not inherited.
//!
//! ```
//! # #[cfg(feature = "shearwater")]
//! # {
//! use divecomputer::{Dive, protocol::shearwater, registry::Family};
//! let family = Family::from_id("shearwater")?;
//! assert_eq!(family, Family::Shearwater);
//! // Raw log bytes come from a saved download, not a DiveJSON document.
//! let result: divecomputer::Result<Dive> = shearwater::parse(&[]);
//! assert!(result.is_err()); // Truncated logs are rejected.
//! # }
//! # Ok::<(), divecomputer::Error>(())
//! ```

#![no_std]
#![forbid(unsafe_code)]

pub use divecomputer_core::dive::{Dive, RawDive};
pub use divecomputer_core::{
    Error, Result, bytes, checksum, cobs, dive, frame, irda, ring, slip, units,
};
pub use divecomputer_protocol as protocol;
pub use divecomputer_protocol::registry;

/// Shared transport traits and optional native, browser and device adapters.
///
/// Trait contracts follow the [transport specification](https://michidk.github.io/divecomputer-rs/spec/transports/).
/// Concrete adapters are selected by transport features and the build target.
pub mod transport {
    pub use divecomputer_core::transport::*;

    #[cfg(feature = "transport")]
    pub use divecomputer_transport::*;
}

/// DiveJSON conversion, model types and serialization (`export` feature).
///
/// Uses the shared [dive model](https://michidk.github.io/divecomputer-rs/spec/common/data-model.html).
/// [`to_divejson`](crate::export::to_divejson) preserves recorded values and returns
/// a validated document; [`to_string_pretty`](crate::export::divejson::to_string_pretty)
/// writes it as JSON text.
#[cfg(feature = "export")]
pub mod export {
    pub use divecomputer_export::*;
    pub use divejson;
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
