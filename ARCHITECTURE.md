# Architecture

This document describes how the Rust crates are structured and why. It is the reference
for design decisions; `AGENTS.md` turns it into rules for day-to-day work. Change this
document in the same pull request as any change that departs from it.

Status: protocol implementation remains partial. All 39 audited specification groups
have feature-gated source modules and synthetic integration tests. The registry offers
stable family identifiers and a typed `Parser` enum carrying required identity, model,
clock and interpretation context. Its convenience parser handles self-describing formats.
No group establishes full model/transport parity or hardware compatibility. The pinned
inventory and evidence requirements are in [the coverage audit](docs/protocol-coverage.md).

Shearwater includes the Predator full-memory path. Legacy Predator identification
uses the cached dump rather than Petrel data items; ring extraction preserves the
identity block and supports fingerprints and consumer cancellation. Serial byte order
follows the block parser and still needs captured-device confirmation.

Browser BLE carriages are registered only when their service and characteristic roles
have an executable browser route. Recognizing a device name does not register a carriage.
Native serial, USB, IrDA and mounted-file backends remain incomplete. The core `FileStore`
trait supports host-mounted directory access and does not implement SCSI/FAT or MTP.
Core also supplies checked integer reads, rings, serial settings, USB control/bulk traits,
COBS and the shared CRC-protected frame used by McLean and Tecdiving.

`divecomputer-transport` supplies browser Web Bluetooth, Web Serial and a clock,
plus the
feature-gated native/WASI read-only `MountedFiles` backend for mounted devices.
Its filesystem operations are blocking; applications with event loops must run
those downloads on a worker. The `mass-storage` feature supplies a read-only SCSI block backend over
selected duplex USB endpoints. It validates READ CAPACITY(10), READ(10) and BOT
status wrappers. Core supplies a read-only FAT12/16/32 `FileStore` over a
selected partition, with checked geometry, bounded cluster chains and directory
scans, ASCII short names and UTF-16 long names. OEM code pages, exFAT, automatic
partition selection and hardware validation remain open. The `mtp` feature supplies a read-only
standard PTP/MTP `FileStore` over selected duplex USB endpoints, with bounded
directory traversal and standard 32-bit object sizes. It can feed Garmin file
downloads; automatic interface selection and device validation remain open.
`divecomputer-export` converts the shared model to DiveJSON through `divejson`.
The Wasm API adds family-aware downloads, parsing and exports while retaining the
original Shearwater bindings and DiveJSON/UDDF converters. New raw browser backups
retain family, numeric model code, serial and date-reconstruction context. Pelagic
exports require the device serial; parsers never invent it from a dive record.
Ratio UART and Uwatec packet sessions have concrete browser BLE carriages. Raw
backups retain tagged parser context for Ratio firmware and Uwatec clock correlation,
including interrupted downloads. Uwatec legacy dates use the saved host/device
correlation in UTC; modern logs retain their own recorded offset. Ambiguous Galileo
layout flags continue to require explicit policy rather than an inferred layout.
Pelagic VTX has a separate raw GATT carriage. Its `VtxLink` uses the shared packet
stream adapter, omits wrapped-BLE access control and selects 16-byte memory reads;
the session checks the advertised identity against version and configuration data.
Mares Genius-generation BLE uses the common version exchange to select fixed or
variable framing, then cross-checks the model object and retains the six-digit serial.
Binary-memory Mares models sharing the service use exact version-name selection and
their own parser context. Quad queries flash size before choosing the memory layout.
The shared core `PacketStream` adapter preserves notification tails for Ratio and
fixed-mode Mares; variable-mode Mares retains whole notifications.
The browser uses the compiled BLE carriage registry for service permissions and
download dispatch. Generated Wasm must be rebuilt before new drivers become
available in the preview. Existing generated Shearwater bindings remain usable
while that build is pending.

COSMIQ browser downloads discover unique writable and notifying roles within the
reported Nordic UART service and limit writes to 20 bytes. Automatic selection
requires the documented COSMIQ name because Nordic UART is not a device identity;
its UUID remains an optional service permission, not a standalone chooser filter. Deep Six uses the
captured `f000ffe0` / `f000ffe1` service and bidirectional characteristic; its
existing frame adapter assembles length-delimited responses across notifications.
Both routes retain identity and raw backup data. The browser resolves all accessible
registered services before choosing a family, merges the compatible Mares routes,
and uses documented names to distinguish Ratio from McLean on their shared service.
An unresolved ambiguity fails before protocol commands. These routes have simulated
GATT coverage; their hardware transfer validation remains open.

Browser serial routes retain model identification for Cressi Edy/Leonardo, Suunto
Solution/EON/Vyper/D-series, Sporasub, the legacy Oceanic cable protocols, Seac and
Ratio. Solution/EON requires an explicit model because that wire cannot identify it.
Goa backups use tagged parser context with the original first nine identity bytes
and the resolved two-byte format number. Each raw record contains its complete
15- or 23-byte index entry followed by the unchanged dive payload. This preserves
mode and fingerprint context per record and allows the parser to cross-check the
index against the payload. This browser container is not a new device wire format.

The browser tools keep dive data on the user's device. `scripts/build-pages.sh`
stages both tools under `tools/` with the mdBook documentation. Decisions marked
**open** below still need validation before they are final.

## Goals

1. **One library, every target.** The same protocol code runs natively (Linux, macOS,
   Windows, Android) and in the browser (`wasm32-unknown-unknown`) from day one. No
   protocol code is written twice for different targets.
2. **Library quality.** Small, well-named public APIs; types that make invalid states
   unrepresentable; no panics on device input; documented errors.
3. **No duplication.** Checksums, framing, ring buffers, byte decoding, BLE chunking and
   USB-serial chip handling each exist exactly once.
4. **Permissive licensing.** MIT OR Apache-2.0 for our code; dependencies must not be
   copyleft (see [Dependency policy](#dependency-policy)).
5. **Deterministic tests without hardware.** Every protocol is tested against recorded
   device sessions.

## Layers

```
┌───────────────────────────────────────────────────────────────┐
│ divecomputer            facade: model, protocols, backends    │
├──────────────────────────────┬────────────────────────────────┤
│ divecomputer-protocol        │ divecomputer-export            │
│  one module per family:      │  UDDF, Subsurface XML, CSV,    │
│  download + parse            │  DiveJSON                      │
├──────────────────────────────┴────────────────────────────────┤
│ divecomputer-core   (no_std + alloc)                          │
│  dive model, units, time, checksums, framing codecs,          │
│  byte reader, ring buffer, transport traits, errors           │
├───────────────────────────────────────────────────────────────┤
│ divecomputer-transport  backends selected by feature + target │
│  serial | usb (incl. FTDI/CP210x/PL2303/CDC) | hid | ble |    │
│  files  ·  native and web implementations                     │
└───────────────────────────────────────────────────────────────┘
  divecomputer-wasm   wasm-bindgen API for JavaScript (npm)
  divecomputer-cli    native tool: download, record, replay, export
```

Dependencies only point downwards. `divecomputer-protocol` depends on the transport
**traits** in `divecomputer-core`, never on `divecomputer-transport`, so protocol code
cannot reach a platform API.

### Crates

| Crate | Purpose | `no_std` | Notes |
|-------|---------|----------|-------|
| `divecomputer-core` | Shared vocabulary: dive model, units, time, errors, checksums, framing codecs (SLIP, HDLC, COBS), byte reader, ring-buffer walker, transport traits | yes (+`alloc`) | No platform or runtime dependencies |
| `divecomputer-protocol` | One module per protocol family (`suunto::eonsteel`, `shearwater`, ...), each behind a Cargo feature named after the family | yes (+`alloc`) | Generic over core transport traits |
| `divecomputer-transport` | Concrete transports. Features `serial`, `usb`, `hid`, `ble`, `files`; backend chosen by target | no | The only crate that touches OS or browser APIs |
| `divecomputer-export` | Writers for exchange formats | yes (+`alloc`) | Consumes only the core dive model |
| `divecomputer` | Application facade: shared model, family registry and protocol APIs, optional transport backends and DiveJSON export | yes, without transport backends | What most Rust applications depend on |
| `divecomputer-wasm` | `wasm-bindgen` bindings and npm package | no | Thin; no logic of its own |
| `divecomputer-cli` | Command-line tool | no | Also the recorder for test sessions |

### Application facade

Applications depend on `divecomputer`; the lower-level crates remain implementation
dependencies. Documentation presents the facade as the primary Rust API. Registry
releases must also publish its implementation dependencies in dependency order.

`divecomputer` re-exports existing implementations without adding a dispatch layer.
`Dive`, `RawDive`, units and the core error type are available at the facade root.
`protocol` exposes family modules and `registry` exposes the existing typed parser
dispatch. `transport` always exposes core traits and adds concrete backends when a
transport feature is enabled. `export` provides DiveJSON conversion plus the `divejson`
model and text writer, so consumers need only one direct dependency.

The default enables only `shearwater`. Each protocol family has a forwarding feature;
`all-protocols` selects them all without enabling concrete transports. `serde` forwards
core model serialization. `ble`, `serial`, `usb` and `hid` select the corresponding
native and browser backends; target gates in the backend crate select the platform.
Native BLE requires Tokio. `files`, `rfcomm`, `usb-serial`, `mass-storage`, `mtp` and
`irda` expose the existing file and device adapters. Dependency defaults are disabled
in the facade so selecting one family does not implicitly select Shearwater or BLE.

The facade is `no_std` with `alloc` for parsing and export; concrete transports may
require `std` and platform APIs. Consumers still select devices and invoke the
family-specific download functions with their transports. A unified `Downloader`
and a complete model descriptor registry remain planned. The facade and its implementation
dependencies share one workspace version and coordinated registry release. The Wasm
bindings remain private on crates.io; application examples use a checkout until the
facade release is available.

Protocol families are modules behind features rather than separate crates. Forty-plus
crates would multiply release and version work without improving isolation, because all
families depend on the same core and nothing else.

## Key design decisions

### Async protocols over minimal transport traits

Browser device APIs (WebUSB, WebHID, Web Bluetooth, Web Serial) are promise-based and
cannot block. Protocols are therefore written as `async fn`s that are generic over small
transport traits. They are runtime-agnostic: no Tokio, no async-std, no executor-specific
types in `core` or `protocol`.

Download protocols are strictly sequential request/response exchanges. A full sans-IO
state machine per family (the quinn-proto/str0m style) would add a hand-written state
enum and event loop to each of ~45 families for no gain here; async functions express the
same sequence directly. Determinism comes from the injected clock and the replay
transport instead (see [Testing](#testing)).

Parsing is separate and synchronous: a download produces raw dive records, and pure
functions turn raw records into the dive model. Parsers are `no_std`, fuzzable, and can
re-parse stored raw data without a device.

```
download (async, needs transport)  →  RawDive { bytes, fingerprint, device info }
parse    (sync, pure)              →  Dive
```

### Transport traits by capability

Transports differ in kind, not just in backend. Protocols state exactly what they need
through trait bounds, so a protocol that needs DTR/RTS cannot be handed a BLE link.

| Trait | Shape | Implemented by |
|-------|-------|----------------|
| `ByteStream` | async read with timeout, write, purge | serial, USB-serial chips, Bluetooth classic, BLE GATT-serial adapter, IrDA |
| `SerialControl` | baud rate, data bits, parity, stop bits, DTR, RTS, break | serial, USB-serial chips |
| `PacketLink` | async send/receive of whole packets with a maximum size | USB HID reports, BLE characteristics, USB bulk endpoints |
| `ControlTransfer` | USB control requests | raw USB (e.g. Atomic Cobalt) |
| `FileSource` | list and read files | USB mass storage and MTP exposed as files, browser file upload |
| `Clock` | `now()` and async `sleep()` | native timer, browser `setTimeout`, virtual clock in tests |

Borrowed `ByteStream`, `PacketLink` and `SerialControl` implementations let the
host retain transport ownership while a family session runs, so it can await
cleanup even when initialization or download fails. Web Serial retains one pending
read across timeouts, preserves unread chunk tails, drains stale input with a bounded
idle read, supports explicit modem lines and BREAK, and releases both stream locks
before closing or reconfiguring the port. It cannot provide driver-level input flush.

Shared adapters live once in core and turn one shape into another, for example a
`PacketLink` plus BLE chunking rules into a `ByteStream` ("GATT serial"), or SLIP/HDLC
framing over a `ByteStream`.

**Open:** `async fn` in public traits has no `Send` bound. Browser futures are not
`Send`; native multithreaded executors want `Send`. Prototype `trait-variant` (a `Send`
variant generated from one definition) against a single-threaded-only API before fixing
the trait signatures.

### Transport backends

One implementation per transport kind wherever a crate covers native and web:

| Kind | Native backend | Browser backend | Notes |
|------|----------------|-----------------|-------|
| Raw USB | `nusb` workers | `web-sys` WebUSB | Vendor control writes and bounded bulk input; Atomic Cobalt uses configuration 1, interface 0, endpoint 2 |
| USB-serial chips | Direct FT232B/R, CP210x and CDC ACM adapters over duplex nusb | Web Serial through the OS driver; explicit duplex WebUSB for FTDI/CP210x | PL2303 has an explicit Legacy/HX/HXN generation adapter; browser CDC purge remains open |
| Serial (OS driver) | `serial2` plus `blocking` workers | `web-sys` Web Serial | Also Bluetooth classic SPP on both sides |
| USB HID | `hidapi` workers | `web-sys` WebHID | `WebHidLink` implements `PacketLink` for Suunto and Uwatec report conventions; native `NativeHid` shares those conventions |
| BLE | Linux BlueZ through `zbus`; Windows/macOS through `btleplug` | `web-sys` Web Bluetooth | `rblue` (both) is too young today; revisit |
| Files | `std::fs` mounted directory | browser directory-upload `File` selection | Garmin, Divesoft, XDeep; direct MTP and directory-handle access remain open |

WebUSB, WebHID, Web Serial and Web Bluetooth bindings in `web-sys` require
`--cfg=web_sys_unstable_apis`. Configuration in a dependency is not inherited, so the
`divecomputer-wasm` crate and every downstream browser build must set it; the README and
`.cargo/config.toml` say so.

### Dive model

- Defined once in `divecomputer-core`, informed by `docs/spec/common/data-model.md`.
- SI units with lightweight newtypes (`Depth` m, `Temperature` °C, `Pressure` bar,
  `GasFraction` percent, `Volume` litres, nonzero `HeartRate` beats per minute) so conversions happen once, at the parser boundary. Elapsed times
  are `core::time::Duration`, serialized as milliseconds.
- One `Dive` is one device's recording of a dive, mirroring a DiveJSON recording: header
  values, gas mixes and tanks (referenced by index), samples, and events on the same
  elapsed-time axis. Unknown values are `None`, never zero.
- Time with `jiff`: civil date-time plus an optional UTC offset, because many devices do
  not know their time zone.
- Every dive keeps its raw bytes and fingerprint so it can be re-parsed after parser
  fixes and so incremental downloads stop at known dives.
- `serde` support (`Serialize` only, today) behind the core crate's `serde` feature.

### Export

The shared `Sample` stores a recorded decompression ceiling independently of the next
stop. A ceiling of zero records an explicit cleared obligation; an absent ceiling
means the device did not supply it. `Deco::Stop::time` is optional so a depth-only
stop does not acquire an invented zero duration. Known durations, including an
explicit zero, remain present. Hosts constructing stops must wrap known durations
in `Some`; parsers do not infer a ceiling from a next-stop depth.

`divecomputer-export` maps the dive model onto other crates' typed models rather than
writing formats itself. DiveJSON goes through the `divejson` crate, which validates every
document it writes; UDDF is meant to come from `divejson`'s own DiveJSON-to-UDDF writer, so
the dive model is mapped once. One core `Dive` becomes one DiveJSON dive with one
recording:

- Units: depth and recorded ceilings in centimetres, temperature in hundredths of a °C, tank pressure in tenths
  of a bar, ppO₂ in hundredths of a bar, CNS in tenths of a percent, NDL and TTS in
  seconds, times in milliseconds; rounding is half away from zero.
- Ceiling channels contain positive recorded values only. Explicit zero and absent
  ceilings become gaps as required by DiveJSON. Next-stop depth/time remain separate
  and are not written as ceilings. UDDF has no independent ceiling field; its
  required stop duration must not be invented to carry one.
- `started_at` carries an offset only when the dive has `utc_offset`; otherwise it is a
  local date-time. A dive without a start cannot be exported.
- Identity: `uuid5(DIVE_NAMESPACE, "dive:" + [brand, serial, device dive number, start])`,
  following the DiveJSON converter guide, so re-exporting a dive keeps its uuid. The
  namespace is `uuid5(NAMESPACE_URL, "https://michidk.github.io/divecomputer-rs/ns/divecomputer")`
  and is fixed forever.
- Cylinders: one per gas mix, plus one per tank that names no mix or shares one with an
  earlier tank; gas numbers are written only where a pressure series or gas switch refers
  to them.
- Not mapped (no DiveJSON member, or not recorded as such): setpoint, sensor ppO₂, deco
  stop depth and time, remaining gas time, vendor events, `max_temperature`,
  `water_density`, heart rate, tank names and transmitter serials, bookmark headings.

`divejson` and, through its `uddf` feature, `uddf` use their published crates.io
releases. No Git or sibling-path dependency is needed.

### Errors

`thiserror`-derived error enums, one per crate, `#[non_exhaustive]`. Device input never
panics: malformed data is an error value naming the family, the field or offset, and
what was expected. Timeouts, checksum failures and protocol violations are distinct
variants because hosts react differently (retry, report, abort).

### Device registry

A static table of descriptors (vendor, model, model code, family, transports, BLE name
patterns, USB IDs) drives discovery and lets the UI list supported devices. It is data,
not code, and is checked against the spec's device tables in tests.

## Testing

| Level | What | Tooling |
|-------|------|---------|
| Unit | Checksums, codecs, byte readers, with the test vectors from `docs/spec` | `cargo test` |
| Property | Codec round trips (SLIP, HDLC, COBS), reader bounds | `proptest` |
| Session replay | Each protocol against recorded device sessions | Replay transport + virtual `Clock` |
| Parser snapshots | Raw dives from captures → dive model | `insta` |
| Fuzzing | 39 parser groups and exposed pure framing decoders; private session framing remains open | `honggfuzz` |
| WebAssembly | Core, protocol and export crates build and pass tests on `wasm32-unknown-unknown` | `wasm-bindgen-test` |

Recorded sessions are the project's most valuable asset. The CLI and the web app have a
record mode that writes a session file (timestamped host writes and device reads, line
settings, timing). Session files contain only data a user explicitly shared.

## Dependency policy

- Allowed licences: MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, Unicode-3.0, Unlicense.
- Not allowed: GPL, LGPL, AGPL, and any dependency derived from such code (for example
  bindings to libdivecomputer).
- Native serial uses `serial2` under BSD-2-Clause OR Apache-2.0, with `blocking`
  under MIT OR Apache-2.0 for worker-pool operations. This avoids an MPL exception.
  Both are optional and only enabled for Linux, macOS and Windows. Configuration,
  modem lines and BREAK use the OS port rather than pretending BLE has those capabilities.
- Enforced in CI with `cargo-deny` (licences, advisories, duplicate versions, sources).
- Prefer well-maintained crates that support `no_std` or `wasm32` where relevant: `crc`
  for CRC tables, `cobs` for COBS, `jiff` for time, `thiserror` for errors.

## Prior art consulted

- quinn-proto, str0m and the sans-IO pattern write-up by Firezone: state machines
  separated from I/O. Adopted for parsing; adapted (async + injected clock) for download.
- `ledger-lib`: one byte-exchange trait, one backend per transport behind features, a
  generic wrapper over enabled backends.
- probe-rs and its WebUSB port, `nusb`'s WebUSB backend, `ftdi-nusb`: async USB for
  native and browser, user-gesture device requests driven from JavaScript.
- `shearwater-rs`: a clean-room protocol crate that does no I/O itself, with a separate
  BLE transport crate.

### Browser mounted-file backups

Garmin FIT and Divesoft DLF imports preserve each complete file as a raw record.
Their file-route fingerprints contain the four-byte start timestamp. XDeep/Genz
Black uses two files per dive; its browser backup record is a four-byte little-endian
summary length followed by unchanged SUMMARY.BIN and LOGBOOK.BIN bytes. Explicit
Black timing and Divesoft point-tail policies are saved in parser context. Folder
imports allow 4096 files and implied directories, 16 MiB per file, and 64 MiB total
emitted raw data. No MTP transport is implied by importing copied files.

Browser BLE profiles distinguish explicit characteristic UUIDs from discovery by
properties. Discovery requires exactly one writable and one notifying or indicating
characteristic, which may be the same object. It prefers writes with response and
uses writes without response only when that is the selected characteristic's sole
write capability. Seac Tablet uses this route, retains its identified model and
serial in backups, and checks that the BLE identity is a Tablet before downloading.
No unknown characteristic UUID is fabricated. Synthetic GATT tests cover fragmented
notifications, wrapping profiles, fingerprints and cleanup, without hardware claims.

Divesoft BLE uses property discovery and preserves the complete 26-byte VERSION
reply in tagged parser context. Its opaque 20-byte BLE fingerprints remain distinct
from four-byte file timestamps. The 16-character VERSION serial and 12-character
DLF serial have no established normalization relationship, so an embedded DLF
serial takes precedence; VERSION supplies identity only when the log omits it.
The original version bytes remain available in either case. Compression is rejected,
and disputed point-tail fields retain their bytes as vendor events by default.

Atomic Cobalt's WebUSB route validates VID:PID 0471:0888 before opening. The
backend preserves short-transfer boundaries, checks transfer status and length,
and closes the device to cancel timed-out I/O. Hosts await interface release and
device close after success or failure. Cobalt raw backups retain the selected
short-transfer policy, physical/simulator log choice and water density in kg/m³.
Density is an explicit host assumption used for pressure-to-depth conversion.

Cressi Goa-family BLE uses property-based role discovery, then reads the three
identity characteristics as 5, 2 and 2 bytes. Unknown or ambiguous GATT roles fail
before protocol commands. The saved canonical identity includes the resolved format,
and each raw record keeps its complete index entry followed by the unchanged log.
Serial and BLE sessions expose streaming callbacks so each record reaches the host
before another is requested; the collecting API remains available for library users.

The shared Mares BLE service can select either object or binary-memory downloads.
Raw results identify the actual family after version detection. Documented BLE
memory products use fixed framing and 128-byte reads. Quad flash-query failure
reconnects before applying the documented 256 KiB fallback, so a failed exchange
cannot leave unread bytes in the following memory session. Unsupported flash sizes
and products without a documented BLE route fail before memory reads.

OSTC Bluetooth composes separate credit and data `WebBluetoothLink` channels in
Wasm. Credit subscriptions complete before data subscriptions and the initial
credit grant. UART writes use the documented write-without-response property;
credit grants wait for acknowledged writes. The shared protocol `CreditStream`
handles packet budgets and replenishment for Terminal I/O and u-blox radios.
The browser requires an explicit OSTC generation and saves interpretation options
with every raw record, using the same download/parser engine as serial.

Solar Link / Z1 uses an auxiliary GATT control characteristic. Its notifications
share the main link's inbox so fragments from both characteristics retain browser
arrival order. Start/end control bytes use writes without response. The Wasm route
requires explicit model, marker handling and index offset, retains those choices in
backups and does not infer a serial from the ambiguous advertised suffix.

McLean Extreme has an experimental browser BLE route using the specification's
provisional Microchip UART mapping. It adapts the GATT link through `PacketStream`
to the same framed session as serial. Writes stay within 20 bytes, incoming frames
may span or share notifications, and the session close command runs after download
or callback failures. The opaque serial bytes are not presented as a decoded serial.
The mapping remains uncertain until confirmed with device traffic.

Native `NativeSerial` implements `ByteStream` and `SerialControl` without requiring
an application runtime. All OS I/O runs on the `blocking` pool. Each read is bounded
by its supplied timeout; a canceled read future remains owned by the stream, and
its late bytes and unread tails are delivered on the next read. Interrupted writes
or line changes poison the connection to prevent unsafe retries. Awaited close
waits for pending reads and releases the OS handle. Linux pseudoterminal
tests exercise actual OS data, timeout, purge and reconfiguration paths. macOS and Windows
compilation is checked separately; no hardware device or modem-line validation is
claimed. `NativeClock` sleeps on the worker pool.

Suunto D9-family backups retain explicit HelO2 header-padding and extended gas-event
policies. The serial choice selects the handshake; identification supplies the actual
model code used by the parser. Undecided layouts remain errors rather than guessing
how many event bytes to consume. Older backups without tagged context retain the
default interpretation.


Native HID uses optional MIT-licensed `hidapi`, with Rust hidraw/basic-udev on Linux
and the native Windows backend. macOS uses the bundled HIDAPI backend. HID report
conventions are shared with WebHID. Enumeration returns exact OS interface paths;
hosts select the appropriate USB identity before opening. Worker reads preserve
canceled receives, and output errors poison the link. HIDAPI exposes no portable
write timeout, so cleanup waits for outstanding OS writes. Synthetic lifecycle
tests and OS builds do not imply hardware replay evidence.


Native raw USB uses optional MIT/Apache-2.0 `nusb`. `NativeUsbBulk` opens an exact
OS-enumerated device, reuses the active configuration when possible and claims a
bulk IN interface without automatic kernel-driver detachment. Worker transfers
preserve short reads and retain canceled receive results. Invalid setup fields and
read capacities fail before I/O. Transfer failures poison the connection; awaited
close drops the endpoint before releasing the interface. Windows requires WinUSB.
Unit checks validate setup conversion, allocation bounds and error categories;
hardware USB transactions remain unverified.


Native Linux BLE uses pure Rust `zbus` with Tokio for BlueZ's D-Bus GATT API.
Protocol code remains runtime-independent. Connection requires an unconnected
exact OS device path, an optional service restriction and a bounded host-selected
write size. Discovery rejects ambiguous UART services or roles. Notification
subscription precedes commands; packet boundaries and canceled receives are
preserved through a bounded channel. Acknowledged writes are preferred unless
explicitly disabled. Cleanup stops notifications and disconnects. Automatic family dispatch remains
separate integration work. No Bluetooth UUID is invented for unknown mappings.

Direct USB UART adapters implement serial traits over shared USB control and bulk
traits. Bridge selection and endpoint/interface discovery belong to the host.
FTDI status headers are stripped once per USB packet. CP2102N purge restores serial
configuration and modem state. CDC drains are bounded and require reusable input
timeouts. Native duplex USB claims additional CDC communications interfaces when
requested and releases them on close. Synthetic bridge replay validation is pending.

Core supplies a bounded incremental IrDA SIR codec with FCS validation and escaping.
An experimental primary-side IrLAP/IrLMP/TinyTP stream adds six-slot discovery,
window-one sequence tracking, duplicate suppression, bounded retries and unsegmented
credit flow. It offers only 115200 baud and 64-byte information fields. Unsupported
QoS and SAR are explicit errors. Physical USB dongle integration remains open.

The optional transport `irda` feature provides a USB bridge-class `ClassBridge`
implementing the core physical-frame contract over duplex bulk USB. Standard
one-byte headers and explicit provisional STIr421x three-byte headers are separate
policies. The host validates descriptors and supplies limits. Native USB's reusable
input timeouts permit discovery; current WebUSB idle timeouts close the device.
STIr4200 raw SIR framing and explicit compatible-device register initialization
are implemented over control reads/writes and duplex bulk USB. TX FIFO polling
is bounded; receive framing preserves partial frames and coalesced tails. The
register facts remain single-source. MCS7780 now has an explicit experimental
SIR route using complete short USB transfers without wire delimiters and the
shared core FCS decoder. Its receive convention remains hardware-unverified.
Other QoS modes and browser discovery
remain open.

USB control input is a separate `ControlRead` capability. Native and browser bulk
backends implement it with bounded buffers and preserve short register replies.
Native interface routing uses the low byte of wIndex for interface recipients.
Awaited native close attempts every claimed interface release and returns the first
failure. Control-read cancellation requires reconnecting.

The PL2303 wrapper reuses the common CDC byte stream and serial controls. Its
constructor performs specification-driven vendor reads/writes, validates every
one-byte reply and selects legacy endpoint halt clearing or HX pipe reset.
Automatic flow control is disabled while preserving unrelated low register bits.
Only explicit standard rates are accepted. HXN uses separate vendor requests,
a combined pipe reset and a masked flow-register update. Multi-port devices and
interrupt status reporting remain open.

Endpoint halt clearing uses a separate `EndpointReset` capability. Native USB calls
the opened endpoint's `clear_halt`, and WebUSB calls `clearHalt`; both reset host
and device data toggles. Legacy PL2303 resets use this capability rather than a
generic setup request. Browser USB marks all pending transfers interrupted before
awaiting them and permits further I/O only after successful result validation.
Explicit device close remains available after errors or canceled futures.

DLF gas-integration configuration maps twelve transmitter slots, tank water capacity,
working pressure and pressure samples. The shared tank model uses `Volume` for water
capacity, and DiveJSON export retains that capacity. Garmin FIT maps pod sensor IDs,
summary endpoint pressures, local timestamp correlations and CCR setpoint alerts.
Elapsed sample times remain relative to UTC start even when local clock metadata exists.

Windows and macOS BLE use optional `btleplug` OS adapters under permissive licences.
Bounded scans retain each adapter with its peripheral handle through connection and
cleanup. UART role selection and cancellation-safe notification reads are shared
with Linux. Writes obey both the requested payload limit and the reported ATT MTU.
All native BLE backends require Tokio; protocol crates remain runtime-independent.
Hardware replay remains open.

The shared sample model retains nonzero heart rates in beats per minute. Garmin FIT,
Uwatec Smart byte-prefix absolute/delta records and Sporasub SP2 populate this field.
Zero readings stay absent. DiveJSON 0.1.0 has no heart-rate channel, so this value
remains in core samples and raw backups until an exchange format can represent it.

Native UART hosts can supply `BleUartCharacteristics` when the service and roles
are documented. This validates exact UUIDs and properties, permitting services with
other writable characteristics. Property discovery remains available for unknown
roles. Linux D-Bus tests exercise exact selection and a complete send/receive/close;
shared synthetic tests reject absent, duplicate and incompatible endpoints.

Native BLE connections can own two exact GATT channels with ordered subscriptions.
Linux uses `connect_channels`; Windows and macOS use `connect_device_channels`.
Both take `BleChannelConfig` values and expose borrowed `NativeBleChannel` links,
so neither channel can outlive its connection. Closing attempts both subscription
stops before disconnecting once, including after a stop failure. The protocol's
`CreditStream::from_subscribed_channels` accepts these borrowed credit/data links
for OSTC Terminal I/O and u-blox radios. The browser uses the same adapter. Hosts
must select acknowledged credit writes and data writes without response, and must
subscribe credits before data. Automatic profile selection and hardware validation
remain open. Linux tests exercise two synthetic GATT channels over actual private
D-Bus traffic; they do not establish device compatibility.


`AuxiliaryPacketLink` describes a separate unacknowledged control writer whose
notifications join the data inbox in transport arrival order. Native Solar Link/Z1
hosts select exact data/control UUIDs with `connect_auxiliary_channels` on Linux or
`connect_device_auxiliary` on Windows/macOS. A single OS signal/notification stream
is captured before connection and subscriptions; independent per-channel listeners
are then discarded. The two channels retain one connection owner, bounded inboxes,
cancellation-safe reads and awaited stop/disconnect cleanup. The browser implements
the same core capability. `tusa_dc_solar_link::AuxiliaryLink` adapts either backend
to the existing protocol session. Generation, index offset and marker policy remain
explicit because their device layouts are provisional. Linux coverage uses actual
private D-Bus messages from a synthetic service, including interleaved notifications
emitted during subscription; hardware replay remains open.


Garmin GFDI can use an ordinary UART carriage or the registered multi-link GATT
service. The protocol's `Multilink` adapter owns one GFDI service handle, supports
ordinary and reliable framing, and keeps one fragment outstanding for reliable
writes. Sequence counters wrap modulo 64, retries update their receive ACK, and
incoming fragments are retained during writes within explicit byte/packet limits.
A failed or canceled write poisons the carriage. Closing drains acknowledgements
for an abandoned fragment before validating the scoped management response.
Browser discovery tries documented GATT pairs and registers GFDI before transfer.
Synthetic replays and a state-machine fuzz target cover these paths; Descent
firmware compatibility, authentication and compressed transfers remain open.


Garmin's `parse_dives` expands explicitly indexed apnea lap intervals with matching
summaries while retaining `parse` as the aggregate activity API. It validates
compressed and full lap-end timestamps, ignores unselected lap fields, partitions
samples/events once and rebases them to recorded lap starts. The browser emits a
`recordings` array per raw activity. Backup import displays those recordings, and
DiveJSON/UDDF export expands each raw activity once. Raw backups retain one copy
of each unchanged FIT file. Unindexed apnea activities remain aggregated.


Native Linux/Windows RFCOMM uses a caller-selected Bluetooth address and channel,
without an OS serial-port mapping. `NativeRfcomm` implements the shared byte-stream
trait with worker-based socket I/O, explicit deadlines, retained canceled reads,
poisoned failed writes and awaited close. `socket2` and `async-io` keep it independent
of a caller runtime. Platform socket-address construction is the single private
unsafe exception; other crates retain crate-level `forbid(unsafe_code)`. OS pairing
and SDP discovery remain host responsibilities. Loopback OS socket tests and ABI
checks are synthetic transport evidence, with Bluetooth hardware validation open.


Oceans S1 uses one Nordic UART channel with acknowledged text commands and
unacknowledged XMODEM controls. Core's `UnacknowledgedPacketLink` exposes the explicit
second write mode on the same channel; the browser backend implements it without
changing the default mode. The session chunks commands, assembles bounded LF replies
and preserves notification tails for bulk reads. Automatic Nordic UART dispatch
requires the documented COSMIQ name or S1 prefix. The S1 mapping comes from a pinned
mirrored vendor app and remains hardware-unverified. Raw S1 backups retain eight-byte
timestamp fingerprints; browser parsing limits continuation expansion to 100,000 samples.

Native BLE connections and their borrowed channels also implement explicit writes
without response. Discovery retains the selected characteristic's support for that
mode. Per-write selection leaves the configured default unchanged and shares the
existing capacity checks, deadlines and poisoning after failed or canceled writes.
Linux synthetic D-Bus tests check mode selection, unsupported-mode rejection and
subsequent default writes; macOS/Windows use the same selected-property contract.
