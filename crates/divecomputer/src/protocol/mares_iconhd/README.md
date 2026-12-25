# Mares Icon HD memory protocol

Feature: `mares-iconhd`. This module uses only `alloc`, core transport traits and pure
parsers. `Session::new(stream, clock, model, mode)` accepts an already configured serial
stream (115200 8E1, DTR/RTS cleared) or a transparent BLE stream. `version` returns the
complete undecoded version reply. `Session::open_serial` applies those settings through `SerialControl`. Select `Model` explicitly; product detection and Quad
flash-size selection are caller responsibilities. BLE stream backends must preserve all
received bytes and support writes split to 20 bytes.

`dump` reads the selected image using bounded memory requests. `download` extracts newest
first and stops at a matching ten-byte fingerprint or callback break. `extract` performs
the same walk offline. `parse(record, &Context::new(model))` validates record sizes, local
dates, gases and pressure indices, then returns the common dive model. Supply a confirmed
serial through `Context::serial`; disputed serial offsets are never guessed.

The Mares-specific `wire` module also serves Genius and the older Mares ASCII family's
checked extraction wrappers. General byte access, ring geometry, exact reads and checksums
come from core. Both serial acknowledgement ordering and immediate BLE payload ordering
are implemented. Commands retry timeout/framing failures four times. A dropped or failed
command future poisons the link; `close` returns transport and clock for backend cleanup.
There is no logout command. Dropping a download future cancels pending I/O. Callback
cancellation happens after the dump, so it does not reduce memory-transfer cost.

Synthetic tests replay a full Puck-layout binary memory download, a wrapped ring,
fallback pointers, incremental stopping, and malformed dates/counts/gas indices. They are
specification-derived data, not hardware captures. No hardware compatibility is claimed.
Smart and Smart Air freedive summaries and Smart Apnea depth profiles are decoded;
non-Smart freedive records expose their established header fields while their undocumented
sample fields remain raw. Unresolved sample flags,
firmware/version fields and serial/ring disputes remain raw. Header duration is absent
when the surface-tail subtraction would be negative. Recorded sessions, snapshots from
real devices and fuzz-run evidence remain outstanding.

Facts: [family specification](https://michidk.github.io/divecomputer-rs/spec/families/mares-iconhd.html).
No external implementation source was read or translated.
