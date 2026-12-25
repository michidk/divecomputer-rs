# Mares Nemo, Puck and Darwin

Feature: `mares-nemo-puck-darwin`, depending on `mares-iconhd` for checked Mares extraction
wrappers. General bytes/rings/checksums/exact reads reuse core. `Session::new(stream, clock,
variant)` accepts a configured 9600 8N1 Nemo/Darwin stream (DTR/RTS set) or 38400 8N1 Puck
stream (DTR/RTS cleared). `Session::open_serial` applies the selected settings through
`SerialControl`. Nemo consumes the 20-byte EE preamble and 512 redundant packets;
Puck polls ASCII-hex reads; Darwin also verifies the interface echo and pauses before
commands. ASCII checksums cover ASCII digits, not decoded bytes. Four retries follow
framing/timeout failures. Noise scanning is bounded; callers can retry a Nemo session.

`dump(cancelled)` returns a context and complete image, or None when cancelled before a
block. Cancellation and dropped or failed transfers require reconnect. `download` adds
newest-first traversal, fingerprint stopping and callback cancellation. `close` returns
the stream and clock for backend disconnection; there is no logout command. `extract`
walks offline ring images and `parse(record, context)` decodes N/P scuba and freedive
summaries/profiles or Darwin big-endian headers with little-endian profile samples.

Darwin uses the documented 0x8a cursor; the competing per-slot-pointer interpretation
remains unresolved. The 16/24-bit serial dispute, water-type flags, Nemo Air pressure-drop
interpretations and imperial tank volume dispute stay raw. Darwin Air pressure drops
use the documented samples 1,4,7 schedule with checked subtraction. No BLE identifiers or
Puck Wrist hardware claims are introduced. The newest Nemo freedive session's detailed
profile is appended to the raw record; older sessions retain their summaries.

Synthetic tests replay complete Nemo push and ASCII Puck downloads, wrapped rings, fingerprint stops,
ASCII vectors, redundant-copy checks, malformed parser inputs, cancellation poisoning and
Darwin endian differences. They are not hardware captures or hardware compatibility
evidence. Recorded sessions, capture-derived snapshots and fuzz-run evidence remain
outstanding.

Facts: [family specification](https://michidk.github.io/divecomputer-rs/spec/families/mares-nemo-puck-darwin.html).
No external implementation source was read or translated.
