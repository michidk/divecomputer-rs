# divecomputer

Download, parse and export dive computer logs through one Rust dependency. Part of
[divecomputer-rs](https://github.com/michidk/divecomputer-rs), implementing the
[Dive Computer Protocols](https://michidk.github.io/divecomputer-rs/) specification.

[crates.io](https://crates.io/crates/divecomputer) ·
[API documentation](https://docs.rs/divecomputer/)

This is the project's single publishable Rust crate. It contains the shared model,
protocol implementations, transport backends and exporters; select what you need with
feature flags.

Add the published crate to your application:

```toml
[dependencies]
divecomputer = { version = "0.2", features = ["shearwater", "ble", "export"] }
```

Shearwater is enabled by default. Transports and export are optional. To import saved
logs without connecting to a device, select the protocol families you need and omit
transport features. `default-features = false` removes the default Shearwater family.

## Parse a saved log

```rust
# #[cfg(feature = "shearwater")]
# {
use divecomputer::{Dive, Result, registry::Parser};

fn import_shearwater(bytes: &[u8]) -> Result<Dive> {
    Parser::Shearwater.parse(bytes)
}

// Invalid or truncated device data returns an error.
assert!(import_shearwater(&[]).is_err());
# }
```

Pass the unchanged bytes of one dive record, rather than a DiveJSON document or a
browser backup envelope. `registry::Parser` carries family-specific model, identity,
clock and interpretation context where required. The functions under
`protocol::<family>` expose each family's parsing and async download APIs.

## Features

| Feature | Effect |
| --- | --- |
| `shearwater` (default) | Shearwater parsing and download sessions using caller-supplied transport traits |
| Family name, such as `pelagic-atom2` or `garmin-descent` | Enables that family's APIs under `protocol`; see the [protocol guide](src/protocol/README.md) |
| `all-protocols` | Every implemented family; enables no concrete transport backend |
| `serde` | Serialization of the shared dive model |
| `export` | DiveJSON conversion plus model types and JSON writing under `export::divejson` |
| `ble` | Native BLE on Linux/macOS/Windows, Web Bluetooth in the browser |
| `serial` | Native serial on Linux/macOS/Windows, Web Serial in the browser |
| `usb` | Native USB on Linux/macOS/Windows, WebUSB in the browser |
| `hid` | Native HID on Linux/macOS/Windows, WebHID in the browser |
| `files` | Mounted device directories on native/WASI, uploaded files in the browser |
| `rfcomm` | Bluetooth classic RFCOMM on Linux and Windows |
| `usb-serial`, `mass-storage`, `mtp`, `irda` | Device adapters over caller-supplied USB/transport capabilities |
| `transport` | Enables `std` and browser backend prerequisites; transport features select their adapters automatically |
| `uddf` | Enables `std`, export and the DiveJSON-to-UDDF writer under `export::divejson::uddf` |
| `std` | Enables the standard library without selecting a concrete transport |

`Dive`, `RawDive`, `dive`, `units`, `Error` and `Result` are available without any
features. `transport` always exposes the core transport traits. Concrete backends
appear under `transport::native`, `transport::web` and the selected adapter modules.
Platform availability and runtime requirements are described in the
[transport guide](src/transport/README.md). Native BLE requires Tokio with
I/O and time enabled; applications select devices and own their connection lifecycle.

Without `std`, parsing and DiveJSON export are `no_std` with `alloc`. Transports and
UDDF conversion enable `std`. For embedded parsing and DiveJSON export:

```toml
[dependencies]
divecomputer = { version = "0.2", default-features = false, features = ["all-protocols", "export"] }
```

## Export parsed dives

The `export` feature exposes both conversion and JSON writing without another direct
dependency. A minimal dive with a known start can be exported as follows:

```rust
# #[cfg(feature = "export")]
# {
use divecomputer::{Dive, export::{to_divejson, divejson}};

let mut dive = Dive::default();
dive.start = Some("2026-11-25T10:00:00".parse()?);
let document = to_divejson(
    &[dive],
    "2026-11-25T12:00:00Z".parse()?,
    divejson::Generator::new("my-app"),
)?;
let json = divejson::to_string_pretty(&document)?;
assert!(!json.is_empty());
# }
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Browser builds

Rust applications targeting `wasm32-unknown-unknown` can use the same features. When
using browser backends, put this in the application's `.cargo/config.toml`:

```toml
[target.wasm32-unknown-unknown]
rustflags = ["--cfg=web_sys_unstable_apis"]
```

This setting enables the unstable Web API bindings in `web-sys`; a dependency's Cargo
configuration is not inherited. Browser device selection still requires the Web APIs'
user gestures and permissions. JavaScript applications can use the separate
[Wasm bindings](https://github.com/michidk/divecomputer-rs/tree/main/crates/divecomputer-wasm).

Licensed under either of Apache License, Version 2.0 or MIT license at your option.
