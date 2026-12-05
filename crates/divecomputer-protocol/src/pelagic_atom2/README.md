# Pelagic Atom2 implementation evidence

The implementation was written from protocol facts in the repository's
`docs/spec/families/pelagic-atom2.md` and `pelagic-common.md`. No GPL/LGPL source
implementation was copied or translated, and no dependencies were added.

The primary replay target is Aqualung i770R (`4651`, BLE prefix `FQ`). Its L-HR
layout uses logbook addresses `2000..10000`, 16-byte entries, and profile
addresses `40000..640000`. High-memory F6 page numbers are relative to `40000`
and use 256-byte pages. The packed field at entry offset 12 trims each returned
record to its actual 16-byte page length.

`tests/pelagic_atom2.rs` constructs synthetic memory and deterministic serial/BLE
exchanges. It covers newest-first delivery, fingerprints, consumer stop,
cancellation followed by close, logbook and profile wrap, erased entries,
overwritten profiles, oversized BLE version replies, E5 ACK/NAK, checksums and
retries, malformed BLE headers/lengths and malformed parser inputs. These are
simulated exchanges, not device captures or hardware verification.

The pure parser emits core `Dive` values. The i770R interpretation follows the
mainline facts documented in the specification when sources disagree: footer
duration and minimum temperature, depth mask `0FFF`, water flag set = fresh,
start pressure at `h+2`, and default 2-psi AA records. `parse_with_year` accepts
an explicit reference year for single-digit year reconstruction; parsing never
reads a host clock. The parser bounds surface-interval expansion to one million
samples and returns an error above that limit.

The tables also describe the other documented Atom2 layouts and parser
geometries, but those devices lack replay evidence here. This unit does not
establish complete family or libdivecomputer/DiveMate parity. In particular:

- React Pro White records dispatch to the shared Veo parser after Atom2 download.
  A synthetic registry test verifies the model context, shifted interval and sample fields.
- i450T's alternate freedive ring is available through explicit `Logbook::I450tFreedive`
  download selection and `parse_i450t_freedive`. The primary logbook remains the default.
  This single-source format uses a separate 32-byte fingerprint and saved logbook
  context. Synthetic replays cover incremental stopping and callback cancellation;
  hardware confirmation remains open.
- Unrecognized version strings are rejected; speculative size-tag fallback is
  not used.

`SerialLink::open` applies the documented model-specific baud rate and 8N1
framing through core `SerialControl`, raises DTR, pulses RTS and waits before
purging. Control failures stop setup before any protocol command is sent.
`SerialLink::new` remains available for host-configured streams. The transport crate now supplies an optional native
OS serial backend; this protocol adapter remains independent of it.

`VtxLink` implements the distinct VTX GATT service as a transparent byte stream.
It skips E5 access control, preserves fragmented notification bytes, and uses
16-byte B1 memory reads. The specification distinguishes this Bluetooth path
from VTX USB B8 reads. `Atom2::connect` rejects an EW advertised name on the
wrapped link and a non-VTX name on the raw link, then checks version and config
identity normally. The browser selects the documented service using the EW
prefix and retains model, serial and reference year in backups. UUID evidence
remains single-source. Native and real-Wasm GATT tests are synthetic.

Cargo tests, Clippy and target builds must run after the shared resource limits
permit them. Formatting checks alone do not establish compilation or runtime
correctness.

An i770R raw backup supplied during debugging reproduces nine parser errors across
38 dives. Its BB surface records store binary seconds rather than BCD. The parser
selects binary surface durations for i770R and retains BCD for older models.
Regression tests combine the observed duration bytes with synthetic headers and
ordinary samples. The private backup is not committed; it is parser evidence,
not a recorded transport session or proof of every i770R firmware variant.
