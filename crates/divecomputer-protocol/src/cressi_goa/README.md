# Cressi Goa implementation evidence

Original MIT OR Apache-2.0 implementation written from `docs/spec/families/cressi-goa.md`.
No external implementation code was copied or translated.

`encode`/`decode` implement the binary serial frames and XMODEM CRC. `Identity::parse`
preserves 9/11 raw identity bytes, derives or reads format versions 0..5 and rejects
unknown mappings. `index` preserves complete 15/23-byte index entries.
`Record::new` restores saved identity, entry and record context with checks.

`Session::open` applies serial wake-up variant A with a host `SerialPort` and
core `Clock`; `configured` identifies a previously configured `ByteStream`.
`download` selects the version-specific index command and performs real dive
requests newest first with fingerprint stopping and record/index cross-checks.
Bulk serial transfers check block CRCs, ACK each accepted block and EOT, and
NAK corrupted blocks with a five-failure bound. The undocumented three-byte
bulk header is not assigned invented meanings. Clock setting and exit are real
serial commands with checked acceptance frames.

`BleSession` sends the distinct BLE commands, including big-endian dive numbers,
handles fragmented/coalesced notifications, checks the final text trailer and
retains exactly the announced payload. The documented length convention means L
payload bytes plus the two-byte length. Tests include the 510-byte boundary
where accounting for the length bytes changes the transfer size.
The host must discover and validate characteristic properties and concatenate the
identity reads. No BLE discovery/backend is added and disputed UUID roles are
not presented as verified. Native serial remains a separate configured route.

`parse(&Record)` is pure, checks the header CCITT-FALSE CRC, exact sample count,
mode/version layouts, date, sample-rate indexes and gas indexes. All specified
format/mode layouts exist, including v4 advanced freedive statistics retained raw.
Partial semantics apply to unresolved specification fields: old freedive duration
stays raw; all header temperature words stay raw because sign is disputed;
sample temperatures with their sign bit set stay raw. Gauge and old freedive
header statistics follow the main offset tables. Surface-period samples follow
the main type-2 interpretation. These choices are not hardware-verified.

Cartesio, Goa, Leonardo 2.0, Donatello, Michelangelo, Raffaello, Neon and Nepto
share format-based command/parser implementations. This does not mean that every
model/firmware/mode combination is validated. No actual captures are available.
Integration tests are synthetic specification-derived replays, including a
fragmented BLE transfer. They are not recorded sessions.

Parent wiring: expose `cressi_goa` under feature `cressi-goa`. Both other Cressi
features should enable this feature so the common helpers exist once. The
`SerialPort` re-export adds a temporary host adapter contract for line control,
not an operating-system backend. Core currently has no serial-control trait.
Shared helpers should move to core if that common capability is introduced.

Validation on 2026-11-29: 9 integration tests compiled and passed using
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
