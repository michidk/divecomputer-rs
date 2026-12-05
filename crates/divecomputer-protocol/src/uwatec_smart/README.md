# Uwatec Smart implementation evidence

This is original Rust written from the factual family specification at
`docs/spec/families/uwatec-smart.md`. No GPL/LGPL implementation was copied or
translated. The parser uses `core` and `alloc`; platform discovery and native
backends are outside this module.

## APIs and transport boundaries

- `Session::identify` performs optional handshake, model, serial and device-clock
  commands. It returns raw half-second clock ticks. Optional hardware/software
  version commands are not queried.
- `Session::download(since, max_bytes)` performs C6/C4, checks both size values,
  bounds allocation before bulk transfer, extracts complete records newest first,
  and drops a returned fingerprint exactly equal to `since`.
- `extract` splits saved concatenated blobs independently of I/O.
- `Irda` carries logical bytes over an already connected TinyTP byte stream.
  Choose `Handshake::Required` for this route.
- `Packets` handles BLE and HID separately. BLE skips the handshake, waits 800 ms
  in `prepare`, writes unpadded length-prefixed commands and ignores the opaque
  notification header. HID sends padded 32-byte reports and reads the length byte
  of 64-byte reports. Report-ID handling belongs to the backend. Excess packet
  payload survives reads of a C4 prefix followed by the blob. Completed
  responses reject leftover payload; HID bytes outside the declared length remain padding.
- `Serial` handles the cradle preamble, XOR checksum, complete echo, ACK and
  command-labelled response packets. `SerialChecksum` explicitly selects either
  first-packet checksum variant or accepts both. The backend configures 57600 8N1.
- `parse(bytes, model, options)` returns `ParsedDive`, containing the core `Dive`,
  the complete original header and every original sample record with its offset
  and elapsed time. This retains unknown header fields, alarms, heart-rate
  records, bearing, apnea payloads and unknown MISC subtypes without invented units.

The session rejects a skipped IrDA handshake or an enabled BLE handshake.
Serial/HID callers choose the documented startup variant themselves. Reconnect
with a fresh session after any failed session operation. Packet/serial adapters
used directly must also be discarded after an error. The five-second timeout
applies to each underlying read, rather than a total transfer deadline.

## Explicit model coverage

| Codes | Header | Samples | Support limits |
|---|---|---|---|
| 10 | P, 92 bytes | U1 | Legacy clock needs explicit policy |
| 14 | C, 100 bytes | U3 | Legacy clock needs explicit policy |
| 18, 1C | Z, 132 bytes | U4 | Legacy clock needs explicit policy |
| 12 | A, 108 bytes | U2 | Main specification temperature interpretation |
| 13 | A2, 116 bytes | U2 | Disputed freedive bit enabled only by explicit option |
| 11, 19 | G, 152 or T, 84 bytes | B | Conflicting trimix masks reject ambiguous byte 43 by default |
| 15, 20, 22, 24, 26 | G, 152 bytes | B | Known header fields and sample records |
| 17, 25, 28, 31, 32, 34, 42, 50, 51 | T, 84 bytes | B | Gas/tank metadata from MISC, including definitions after samples |

These are partial model implementations, not complete device-support claims.
All documented layouts and prefix tables are implemented. Converted common-model
fields include recorded duration, maximum depth, temperatures, salinity/density,
known mode settings, gas mixes, tanks, depth/temperature/pressure samples,
remaining bottom time when a record supplies it, heart-rate absolute/delta state, gas switches and bookmarks.
Models with no confidently documented settings word leave mode absent.

Unknown model codes are rejected. There is no fallback to another model layout.
Names sharing one code cannot be distinguished. The transport crate supplies native
HID, serial and BLE UART backends plus experimental IrDA adapters. Per-device
route validation, bonding automation, authentication and captured traffic remain open.
The browser now connects the documented GATT characteristics, uses BLE packet framing
and skips the IrDA handshake. Raw backups preserve the host/device clock correlation
for legacy UTC reconstruction. Existing OS/browser bonding must satisfy devices that
require it. Bulk downloads are bounded to 16 MiB before records reach the UI.

`ParseOptions::legacy_time` defaults to unresolved for Smart Pro/Com/Tec/Z. It
can explicitly select the absolute-epoch interpretation or a `ClockCorrelation`
with device ticks, host Unix milliseconds and the dive's local UTC offset.
Newer models use the header's signed quarter-hour UTC offset. Half-second
precision is retained. Offsets outside the range supported by `jiff::tz::Offset`
are rejected, including explicit legacy clock options. The Galileo mask and disputed Aladin 2G freedive bit are
independent options. Sample expansion is bounded by `max_samples`.

Bearing units, apnea summaries and uncertain extended fields
remain raw instead of becoming guessed common-model fields. Alarm bytes remain
raw; documented bookmark and gas-slot bits become core events. Uncertain extra
header fields such as average depth and maximum ppO2 are retained without being
interpreted. The repository fuzz harness covers this parser; captured replay evidence remains open.

## Synthetic fixture provenance and validation

`tests/uwatec_smart.rs` constructs all fixtures in memory. They are synthetic
specification-derived fixtures, not actual captures. No device, serial number or
firmware version has been verified. The worked U1/B samples use the specification's
numbers; the transport replay bytes are independent test-side constants.

Tests cover explicit model layouts, all five sample tables, clock correlation,
quarter-hour offsets, ambiguous Galileo selection, the Aladin freedive option,
late gas metadata, unknown MISC retention, prefix truncation, invalid prefixes,
sample limits, C6/C4 length disagreement, allocation limits, incremental empty
responses, exact-boundary filtering, BLE opaque headers, HID lengths/padding and
both serial first-packet checksums. Full IrDA and BLE replays are deterministic
simulated sessions, not recorded hardware sessions. Startup-policy tests reject
IrDA/BLE handshake choices that contradict the route.

Direct Rust formatting succeeded during implementation. Cargo tests, Clippy,
no_std and WASM builds have not run: unrelated Cargo work was active and the
shared disk initially had only 55 GiB available, below the required 60 GiB.
The parent has registered the `uwatec-smart` feature and module. Review follow-up
adds regressions for surplus BLE/HID/serial response payload and unrepresentable
UTC offsets. These additions still await Cargo validation. LSP diagnostics
were attempted but the Rust language server failed during initialization.
After resource gates are satisfied, validation should use the shared target
directory and the required lock, for example:

```sh
flock /tmp/divecomputer-protocol-cargo.lock cargo test -p divecomputer-protocol --features uwatec-smart --test uwatec_smart
```

This note does not claim compilation, passing tests or hardware verification.
