# divecomputer-wasm

JavaScript bindings for [divecomputer-rs](https://github.com/michidk/divecomputer-rs):
download dive computers from the browser over Web Bluetooth in Chromium-based
browsers. Family-aware BLE routes include Shearwater, Pelagic Atom2, Suunto EON,
Halcyon Symbios, Garmin GFDI V0/V1, DiveSystem/Ratio, Uwatec Smart, Mares,
COSMIQ, Deep Six/Crest and Oceans S1. Pelagic VTX uses its separate raw GATT
service; other Pelagic BLE devices use the indexed wrapper. The Mares shared
service selects Genius-generation or binary-memory framing from the device's
version response and cross-checks the model. Oceans S1 uses the vendor-app UART
mapping, with acknowledged commands and unacknowledged bulk controls.

The new bindings require rebuilding the WebAssembly assets. Hardware validation
and full protocol parity remain incomplete.

## Build

The crate builds against published crates.io releases of
[divejson-rs](https://github.com/michidk/divejson-rs) and
[uddf-rs](https://github.com/michidk/uddf-rs). No sibling checkouts are required.

```sh
cargo build -p divecomputer-wasm --target wasm32-unknown-unknown --release
wasm-bindgen --target web --out-dir crates/divecomputer-wasm/www/pkg \
  "$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)/wasm32-unknown-unknown/release/divecomputer_wasm.wasm"
```

The `wasm-bindgen` CLI version must equal the `wasm-bindgen` crate version pinned in the
workspace `Cargo.toml` (`cargo install wasm-bindgen-cli --version 0.2.129`). The build
needs `--cfg=web_sys_unstable_apis`, which the repository's `.cargo/config.toml` sets.

## Published browser tools

- [Download dives](https://michidk.github.io/divecomputer-rs/tools/)
- [Convert DiveJSON and UDDF](https://michidk.github.io/divecomputer-rs/tools/convert.html)

The converter validates the source and returns the converted text, dive count and a
report of omitted values and conversion decisions. Raw JSON saved by the downloader
can be reopened on its download page. All parsing and conversion runs on the device.

Build the WebAssembly assets with `sh scripts/build-web.sh`. Test the bindings and file
flows with `bun install --cwd crates/divecomputer-wasm` followed by
`bun run --cwd crates/divecomputer-wasm test`. Build the complete Pages artifact with
`sh scripts/build-pages.sh`; this also requires mdBook 0.5.4.

## Local use

`www/index.html` selects a compiled protocol using the device's GATT services,
downloads its dives, shows a summary
of each parsed dive and lets you save the raw and parsed dives as JSON, or the parsed dives
as a [DiveJSON](https://divejson.org) document or as UDDF. Serve `www/` over HTTPS or from
`localhost` (Web Bluetooth needs a secure context), for example
`python3 -m http.server --directory crates/divecomputer-wasm/www`, and open it in Chrome or
Edge.

The Docs & Browser Tools workflow builds and tests both tools together with the
protocol book, then deploys `docs/book/` to GitHub Pages on changes to `main`.
Generated JavaScript bindings and WebAssembly binaries are build output and are not
committed.

## API

```js
import init, { downloadShearwater, exportDiveJson, exportUddf, parseShearwaterDive, shearwaterServiceUuid, convertDiveJsonToUddf, convertUddfToDiveJson } from "./pkg/divecomputer_wasm.js";

await init();
const device = await navigator.bluetooth.requestDevice({
  filters: [{ namePrefix: "Perdix" }],
  optionalServices: [shearwaterServiceUuid()],
});
const { serial, firmware, model, dives } = await downloadShearwater(
  device,
  null, // or the fingerprint of the newest dive you already have
  (dive) => console.log("dive", dive.fingerprint, dive.data.length, dive.dive ?? dive.parseError),
);

// Re-parse a stored raw dive.
const parsed = parseShearwaterDive(dives[0].data);

// Export raw dives as a DiveJSON document (indented JSON text), stamped with the current time.
const divejson = exportDiveJson(dives.map((dive) => dive.data));
// The same document as UDDF XML.
const uddf = exportUddf(dives.map((dive) => dive.data));
```

The example above uses the retained Shearwater API. Other families use
`downloadDevice(device, family, fingerprint, onDive)`, `parseDeviceDive(bytes,
metadata)`, `exportDeviceDiveJson(rawArrays, metadata)` and
`exportDeviceUddf(rawArrays, metadata)`. `bluetoothProfiles()` lists the compiled
download families and their service UUIDs for browser service permissions.

Save the returned `family`, `modelCode`, `serial` and `referenceYear` with the
raw records. Pelagic parsing requires the saved model and reference year to
resolve its date encoding consistently. Pelagic and COSMIQ export also require
the saved serial to distinguish recordings from different devices. Unknown
families and missing required context return errors. Legacy backups without a
family continue to use the Shearwater parser.

Each downloaded dive carries `dive`, the parsed dive as a plain object, or `parseError`
when parsing failed. Parsed dives use the `snake_case` field names of the Rust model in
`divecomputer-core`, depths in metres, temperatures in °C, pressures in bar, gas shares
in percent, times in milliseconds and `null` for unknown values.

Licensed under either of Apache License, Version 2.0 or MIT license at your option.

The file conversion bindings accept UTF-8 text and return an object with `text`,
`dive_count`, and `notes` fields:

```js
const converted = convertDiveJsonToUddf(divejsonText);
const roundTrip = convertUddfToDiveJson(converted.text);
// Each note has kind, at, message, and optional code/member fields.
console.log(roundTrip.dive_count, roundTrip.notes);
```

## Authenticated i330R / DSX downloads

The downloader uses `downloadI330rDevice` for this family. It accepts a stored
16-byte access code or an asynchronous `requestPin` callback returning the six
digits shown on the device. `onAccessCode` receives newly paired bytes before
download begins. The example page keeps these bytes only in memory for the
selected device; PINs and access codes are excluded from raw JSON backups.
Saved dives retain the actual model code and full 64-byte or 512-byte logbook
fingerprint for reproducible parsing. The BLE UUIDs follow the specification’s
likely-confidence table; these browser replays do not establish hardware support.
