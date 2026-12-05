# Protocol parity implementation plan

> **For agentic workers:** Use superpowers:executing-plans to implement this plan task by task. The user explicitly requested implementation now. Continue through the full scope without treating the first driver as completion.

**Goal:** Implement clean-room Rust downloads and parsing for the union of libdivecomputer and DiveMate protocol coverage, with generic application dispatch.

**Architecture:** Protocol-family modules consume the existing core transport traits and produce raw dives and the shared parsed model. Platform backends handle transport only. A device registry drives browser discovery, protocol selection, raw-backup decoding, and export without hard-coded Shearwater assumptions.

**Tech stack:** Rust 2024, no_std + alloc protocol/core, wasm-bindgen, vanilla JavaScript, Bun.

**Spec:** ARCHITECTURE.md, docs/spec/families/README.md, and the individual family documents. Audit the reference catalogs too; the existing spec index is not proof that its coverage is exhaustive.

## Global constraints

- MIT OR Apache-2.0, original code from factual specifications. Never copy code, comments, prose, or table layouts from other projects or add GPL/LGPL dependencies.
- Keep core, protocol, and export no_std + alloc; forbid unsafe code and reject malformed device input without panicking.
- One Cargo build process at a time across all worktrees. Use the existing shared target directory. Do not override it.
- Feature branches only. Publish commits through the managed GitHub signing API, with Michael Lohr and Codex coauthors. No automatic PR creation.
- State documentary, executable, simulated-test, and hardware-tested coverage separately. A protocol stub or vendor-name filter is not a driver.

## Review focus

- Interrupted and malformed transport replies must not become corrupt saved dives or unbounded allocations.
- Ring-buffer wrapping and high-memory addressing must preserve newest-first ordering and exact raw bytes.
- Wrong device/protocol dispatch must fail before sending unrelated device commands.
- Device time, gas fractions, pressure, depth, and temperature require explicit unit conversions and must not invent missing values.
- A raw backup must retain its family/model identity so importing and exporting use the correct parser.

## Task 1: Coverage census and gates

Files: scripts/check-protocol-coverage.py, docs/protocol-coverage.json, docs/protocol-coverage.md.
- [ ] Enumerate the union of reference families/models and map it to specification documents and executable Rust modules.
- [ ] Record download, parse, transport, replay, and hardware evidence independently for every family.
- [ ] Add a rerunnable strict coverage gate that fails for missing implementations; capture the pre-change failure.
- [ ] Identify incomplete/contradictory facts requiring a capture, without inventing protocol values.

## Task 2: Pelagic Atom2 / Aqualung i770R

Files: crates/divecomputer-protocol/src/pelagic_atom2/, crates/divecomputer-protocol/tests/pelagic_atom2.rs.
- [ ] Implement BLE packet framing, version/access handshake, validated reads, high-memory commands, ring-buffer download, fingerprints, and cleanup from the Pelagic specs.
- [ ] Parse the i770R header, footer, samples, gases, tanks, events, and units into the core model.
- [ ] Verify independent byte fixtures, malformed-input cases, wrapping, incremental download, and cancellation with a simulated device.
- [ ] Keep uncertainty visible; do not claim hardware verification without an actual session.

## Task 3: Remaining families, in independently verified batches

Files: crates/divecomputer-protocol/src/<family>/, crates/divecomputer-protocol/tests/<family>.rs, core transport/framing modules when shared.
- [ ] Implement each missing family in the audited census, with its actual session, command/reply validation, raw-download algorithm, and parser.
- [ ] Share framing, decoding, paging, and ring-buffer logic when at least two families need it.
- [ ] Add transport capabilities and platform backends required by the family, including non-BLE devices; report genuine browser limitations accurately.
- [ ] Add replay and malformed-input tests for each unit before advancing its status. A partial family stays partial in the census.

## Task 4: Generic device registry and browser path

Files: crates/divecomputer-wasm/src/, crates/divecomputer-wasm/www/, crates/divecomputer-transport/src/.
- [ ] Expose generic discovery/profile metadata, download dispatch, parsing, and export bindings backed by the library registry.
- [ ] Retain legacy Shearwater backup compatibility and add explicit family/model metadata to new raw backups.
- [ ] Drive browser filters and service permissions from the registry. Route i770R through Pelagic rather than probing only the Shearwater service.
- [ ] Verify actual Wasm bindings with Bun integration tests and update the existing preview.

## Task 5: Verification and publication

- [ ] Run fmt, strict Clippy, native tests, browser-Wasm and no_std embedded builds, cargo-deny, documentation checks, and the strict coverage gate, sequentially.
- [ ] Review the actual source and fixtures, not only agent summaries. Record any unavailable hardware/runtime check.
- [ ] Publish tested units with signed commits; preserve all prior UI work. Keep a reviewable decision trail.
- [ ] Declare protocol parity complete only when every audited family has real executable download and parsing support with the stated transport paths and evidence.

## Integration status, 2026-11-29

All 39 groups have registered partial implementations and synthetic tests. Native,
WASI, browser-Wasm and embedded checks pass for the integrated source. The browser
preview has been rebuilt. A user reports an i770R download completes, but two logs
fail BCD parsing and a subsequent attempt disconnected. Raw backup bytes are still
needed to reproduce those record failures.

Full parity is not complete. Concrete native serial/USB/HID/IrDA/Bluetooth backends,
remaining model/firmware variants, fuzz targets and recorded-session/model-route
evidence remain open. Native mounted-file access and Divesoft DLF downloads were
added during final integration. The final independent review predates those two
additions; no second independent review is claimed. See the coverage inventory and
decision ledger for verified results and limitations.
