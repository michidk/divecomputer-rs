# DiveSystem / Ratio implementation evidence

Original MIT OR Apache-2.0 implementation from the factual family specification
`docs/spec/families/divesystem-idive.md`. No GPL/LGPL source was consulted or translated.

The codec covers the documented 0x55 frame, CRC-16/IBM-3740 (check 0x29b1 for
`123456789`), echo/status/length checking and NAK reporting. Sessions implement
identity, range, newest-first download, incremental fingerprints, cancellation,
unreadable header skipping, bounded busy/timeout/CRC retries and clock setting.
ByteStream and transparent PacketLink UART transports use the core Clock trait.
The caller configures physical serial settings. The browser now establishes BLE
subscriptions using the documented Microchip UART UUIDs and the iX3M command set.
Raw browser backups retain the identified firmware and serial for offline parsing.
This route remains synthetic-test coverage, without captured hardware evidence.

Layouts are table data: iDive 50/42, iX3M 54/54, APOS4 54/64 with three-record
responses. Known model codes are allowlisted. Firmware majors 1..4 are accepted
as specification-derived layout families, not hardware-validated firmware versions.
Other majors and unknown models return Unsupported. A legacy-recorded iX3M log
can be converted to 64-byte records by the APOS4 download firmware. The parser
checks exact count/length and recorded firmware separately from session firmware.
IX5M is a documented advertised-name prefix, not evidence of an additional format.
There is no independently documented IX5M layout to implement.

Integration fixtures are generated synthetic data, never actual captures. Tests
cover framing corruption/truncation, command sequencing, APOS4 padding, gases,
rebreather setpoints, tanks, GPS, time zones, cancellation and malformed layouts.
No actual-device or capture validation is claimed. Full model support is not
claimed: ambiguous legacy deco offset 23 and legacy timestamp time-zone semantics
remain unresolved; ZHL subtypes, VPM settings, GPS altitude, surface interval and
compass bearing lack matching core fields or established semantics. Tank/GPS
interpretation follows specification fields currently marked uncertain. Only a GPS location attached to the
first profile sample can be represented by core Dive. Unknown header/record bytes
remain in RawDive; retain RawDive alongside parsed Dive to avoid losing them.

Integration validation passed in GitHub CI at commit
`a55327c8c261a437ea0a2d45ce59374312d6a2ca`: workspace tests and strict Clippy,
browser Wasm compilation, WASI tests and embedded `no_std` builds. Fixtures remain
synthetic; captured-session and model/firmware evidence remain open.

APOS4 next-stop depths are retained when their duration is unavailable. The common
stop duration is optional; recorded zero and unknown durations remain distinct.
Next-stop depth is not exported as a decompression ceiling.

Legacy 42- and 54-byte samples also retain positive next-stop depths. Their offset-23
field remains uninterpreted because references disagree about its meaning; no stop
duration, NDL or time-to-surface is inferred from it.
