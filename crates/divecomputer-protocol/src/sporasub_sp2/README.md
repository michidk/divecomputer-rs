# Sporasub SP2 implementation evidence

Original Rust from the factual SP2 specification, with no copied or translated
GPL/LGPL implementation. `Session::open` applies 460800 baud/8N1/no flow, RTS low,
DTR high and the startup delay through core `SerialControl`. `configured` accepts
a prepared `ByteStream`. Identification preserves all 23 version bytes and the
serial. Memory download reads the bounded 64 KiB image in 128-byte pages, validates
framing/checksums, retries documented recoverable failures, and emits newest-first
raw dives with six-byte fingerprints. The initial version query is not retried.
Failed or interrupted operations poison the session. Callback stop occurs after
the complete memory image has been read, rather than cancelling an in-flight read.

`extract` validates counts, alignment, lengths and the log endpoint. It accepts
both an unpadded first-free byte and the next aligned record boundary. The stated
16-bit pointer cannot encode the documented 0x10000 endpoint. Zero is rejected
until an actual sentinel convention is established.

`parse` returns `ParsedDive`, with core depth, duration, date, water type and sample
temperatures and heart rate in beats per minute, plus the exact header and a
separate timestamped heart-rate list for existing callers. Header temperatures remain
raw because both their polarity and their offset are disputed; the parser does
not fill core minimum/maximum temperatures with guessed values. Unknown header
bytes remain intact. Pure parsing has no device serial; use the identified session
metadata alongside the raw records.

The integration fixtures are synthetic specification-derived bytes. They cover
the published frame examples, corruption, parser bounds, heart rate, timestamps,
record alignment, incremental stopping, a complete memory download with a retry,
callback stopping and poisoned startup failure. They are not captured sessions.
Feature `sporasub-sp2` is registered. Workspace tests, strict Clippy, browser Wasm,
WASI tests and embedded `no_std` builds passed in CI at commit
`a55327c8c261a437ea0a2d45ce59374312d6a2ca`. Hardware checks remain open.
