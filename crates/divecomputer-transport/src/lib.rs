//! Transport backends for dive computer protocols.
//!
//! Each backend implements a transport trait from `divecomputer_core::transport`. The
//! browser backends live in `web` and exist only on `wasm32-unknown-unknown`.

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub mod web;

/// Read-only mounted-device filesystem backend.
#[cfg(all(
    feature = "files",
    not(all(target_arch = "wasm32", target_os = "unknown"))
))]
pub mod files;

#[cfg(any(feature = "hid", feature = "hid-native"))]
pub mod hid;

/// Native device backends and a runtime-independent clock.
#[cfg(all(
    any(
        feature = "serial-native",
        feature = "hid-native",
        feature = "usb-native",
        feature = "ble-native",
        feature = "rfcomm-native"
    ),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub mod native;

#[cfg(feature = "usb-serial")]
pub mod usb_serial;

#[cfg(feature = "irda")]
pub mod irda;

#[cfg(feature = "mtp")]
pub mod mtp;

#[cfg(any(feature = "mtp", feature = "mass-storage"))]
mod bulk_input;

#[cfg(feature = "mass-storage")]
pub mod mass_storage;
