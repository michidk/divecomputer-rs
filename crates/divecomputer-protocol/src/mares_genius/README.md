# Mares Genius object protocol

Feature: `mares-genius`, depending on `mares-iconhd` for its Mares command engine.
`Session::new(FixedLink::new(stream, clock, mode))` supports serial (504-byte segments)
and transparent BLE fixed mode (124 bytes). `Session::new(VariableLink::new(packets,
clock))` supports whole-notification BLE variable mode (241 bytes). `FixedLink::open_serial` configures
the serial line through `SerialControl`; the caller connects/subscribes to GATT. This module does not invent discovery IDs,
configure pairing, or interpret the optional characteristic.

`Product::from_version` selects fixed or variable BLE framing from the exact
NUL-padded product name in the 140-byte version payload. It excludes serial-only
Horizon and binary-memory models. `Session::identify` cross-checks object
0x2000/02 and obtains the six ASCII serial digits from object 0x2000/04, retaining
leading zeros. The browser connects to the documented common Mares service,
selects the carriage using this version result, and saves model and serial in
raw backups. The optional characteristic is not used. Synthetic real-Wasm GATT
tests exercise both carriages through download, parse, export and backup restore.

`object(index, sub, expected_size)` validates object echoes, announced lengths, segment
toggles and bounds. Expedited responses require an explicit expected size. A host safety
limit caps objects at 16 MiB. Missing-profile abort 0x08000020 is accepted in init or in a
segment response. Other aborts fail the operation. Fixed and packet carriages retry
framing/timeouts with the same command toggle. Dropped or failed uploads require reconnect;
`close` returns the carriage for backend cleanup, with no invented logout command.

`download` reads the count and visits header/profile objects newest first, with a four-byte
timestamp fingerprint and cancellation before each object. Raw records concatenate header
and optional profile. `parse(header, profile)` and `parse_record(concatenated)` are pure.
They validate all record tags, CRC-16/XMODEM, sizes, version ranges, sample counts and gas
references; retain missing profiles as header-only dives; decode OC/SCR samples, NDL/stops,
pressures, gas switches, bookmarks and vendor alarm masks. Unknown data remains in the
caller's raw bytes. The SCR TTS unit, alternative alarm/temperature interpretations and
unknown record bodies are not guessed. Header-only dives have no inferred duration.

Synthetic tests cover profile CRCs, object toggles, early-segment aborts, incremental
stops, cancellation, variable BLE acknowledgement ordering, malformed sizes and dates.
They are not hardware captures. Physical device validation, capture-derived snapshots and
fuzz-run evidence remain outstanding; this is not a full hardware-parity claim.

Facts: [family specification](https://michidk.github.io/divecomputer-rs/spec/families/mares-genius.html).
No external implementation source was read or translated.
