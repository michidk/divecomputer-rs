# Cressi Leonardo implementation evidence

Original MIT OR Apache-2.0 implementation written from
`docs/spec/families/cressi-leonardo.md`. No external implementation source was used.

`read_command` and `decode_read` implement the ASCII framing and CCITT-FALSE CRC
with documented vectors. `Session::open` applies wake-up variant A using a host
`SerialPort`; `configured` accepts a previously configured core `ByteStream`.
`read` executes bounded reads, `dump` checks the binary dump header and CRC,
and `download` identifies the dump and extracts logs. Read/dump retries are
bounded with core `Clock` delays and purging. No shutdown command is invented.

`Identity::parse` uses address zero from the full dump. The disputed 0x1000
identity mapping is accessible with `read` but is never assumed. `extract`
checks ring continuity and profile cross pointers, handles wrapping and
fingerprints and emits header-only records after profiles have been overwritten.
`parse` converts dates, gas, depths, temperature and surface markers separately
from I/O. Raw records retain all settings and unknown header fields.

Leonardo, Giotto and Newton use the documented common layout. Drake has partial
semantic support: identity, download, dates, duration and header statistics work,
but the conflicting sample-depth masks are not resolved. Drake depth words
remain in raw records and are also represented as vendor events without units.
Ascent warning levels are vendor values because their rate thresholds are unknown.
Strict dump-header checking and wake-up variant A still need real hardware checks.
No actual captures are available; all integration fixtures are synthetic.

Parent wiring: feature `cressi-leonardo` must enable `cressi-goa`, and expose
module `cressi_leonardo`. Shared checked readers and `SerialPort` live in
`cressi_goa::shared`. `SerialPort` is a host adapter contract, not a concrete
native backend. Tests and parser code require no native transport dependency.

Validation on 2026-11-29: 5 integration tests compiled and passed using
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
