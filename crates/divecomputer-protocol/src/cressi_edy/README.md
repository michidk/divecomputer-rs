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

Validation on 2026-11-29: 7 integration tests compiled and passed using
`rustc --test` against an isolated `no_std` wrapper containing the three Cressi
modules and the actual core/jiff dependencies. Direct `clippy-driver` checks
passed for production code and these tests with pedantic, arithmetic,
conversion, documentation, visibility and unsafe/panic/indexing/unwrap lints,
with warnings denied. Direct `rustfmt --check` passed. The core dependency was
built with Cargo under `/tmp/divecomputer-protocol-cargo.lock` after unrelated
Cargo jobs had stopped, using the default shared target directory. Protocol
Cargo feature integration, workspace checks and cross-target builds remain for
the parent after wiring. Rust LSP diagnostics were unavailable because the
language server failed to initialize; compiler checks above were used instead.
