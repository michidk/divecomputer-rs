# Cressi Edy implementation evidence

Original MIT OR Apache-2.0 implementation written from `docs/spec/families/cressi-edy.md`.
No external implementation source was copied or translated.

`Session::open` uses a host-supplied `SerialPort` and core `Clock`, performs all
per-byte echoes, preserves the unknown initialization response, identifies the
model and applies the documented baud switch. `dump`, `download`, and `close`
perform actual page reads, pure newest-first ring extraction, and quit. Archimede
pages are nibble-swapped once before extraction. Timeouts and protocol errors
retry the entire command at most five times with delay and purge.

`extract(Model, memory, fingerprint)` validates model-specific pointers and memory
sizes, handles wrap, stops at overwritten profiles and supports incremental
fingerprints. `parse(Model, bytes)` is pure and checks decimal digits, dates,
sample lengths and gas indexes. RawDive retains unknown headers and four-byte
sample extensions. Unknown model codes are rejected instead of selecting a
speculative Edy fallback.

All three documented models have command and layout implementations. This is
partial semantic support: the uncertain minimum-temperature field stays raw,
and the Edy duration interpretation follows the specification's primary
minutes/seconds description. The unknown extension bytes have no invented units.
No actual device capture or hardware verification is available. Tests are
synthetic deterministic replays and generated malformed inputs, not captures.

Parent wiring: expose `cressi_edy` under feature `cressi-edy`. This feature must
also enable `cressi-goa`, because the shared checked byte readers and serial
adapter contract live in `cressi_goa::shared`. No native serial backend is added.
The host must provide an adapter implementing `SerialPort`, which extends core
`ByteStream` with baud/DTR/RTS control. This route can be used by native and web
serial backends when those adapters exist; it is not itself a native backend.

Integration validation passed in GitHub CI at commit
`a55327c8c261a437ea0a2d45ce59374312d6a2ca`: workspace tests and strict Clippy,
browser Wasm compilation, WASI tests and embedded `no_std` builds. The integration
fixtures are synthetic. Captured-device replay and model/firmware validation remain open.
