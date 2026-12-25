# Suunto EON implementation notes

This module is original MIT OR Apache-2.0 code written from the protocol facts in
`docs/spec/families/suunto-eonsteel.md`. The public upstream libdivecomputer
`suunto_eonsteel.c` and `suunto_eonsteel_parser.c` were consulted for factual
clarification of command words, the timestamp preheader, descriptor boundaries,
format widths and descriptor-provided enum names. No implementation was copied
or translated. No GPL/LGPL dependency is used.

`Session::new(link, clock, Carriage::{Hid,Ble})` accepts a core `PacketLink`.
`identify().await` exchanges init and returns `Identity`.
`download(&identity, fingerprint, callback).await` lists the remote filesystem,
sorts validated hexadecimal dive timestamps newest first, and delivers `RawDive`
records. `close()` returns the link. The caller disconnects it; no protocol logout
exists. Raw data is a four-byte local timestamp followed by the entire SBEM file.
`parse(&[u8])` interprets that raw data into core `Dive` without I/O.

HID requests include the report ID and always contain 64 bytes. BLE requests
include CRC-32/ISO-HDLC, HDLC escaping and characteristic writes of at most 20
bytes. A bad BLE reply CRC causes a purge and retransmission with the same
sequence, for at most three attempts. Other failed exchanges poison the session,
requiring reconnection. A complete exchange increments the 16-bit sequence modulo
65536. Directory and file handles are closed after successful wire exchanges even
when their contents fail local validation. A transport/header failure leaves
session state uncertain and is not followed by additional wire commands.

The downloader limits directory entries to 65536, reply payloads to 2048 bytes,
files to 64 MiB and individual reads to 1024 bytes. It rejects a premature EOF
rather than presenting a partial file as complete. It includes the directory path
terminator, the form documented by the primary factual reference.

The parser resolves current descriptors, replacements, extended IDs and lengths,
fixed-width nested groups, decimal enum values and nil sentinels. Group sizes are
memoized per data record, bounded by its remaining bytes, and traversal has a
one-million-operation budget. Descriptor replacement cannot reuse stale sizes. It maps header
duration minus pause, maximum/average depth, device identity, mode, surface
pressure, gases, tank pressures, sample time/depth/temperature/NDL/ceiling,
gas-switch/bookmark/vendor events and rebreather setpoints. Vendor event codes
combine the descriptor ID in the high 16 bits with the file-defined enum value in
the low 16 bits; their value is the active flag. Gas compositions must be present
and sum to at most 100 percent. Unknown valid fields are skipped. Raw records
retain their descriptors and all fields for future parsing.

Facts still requiring vendor documentation or hardware captures:

- `TimeToSurface`, `GasTime`, `Heading`, tank volume and rated-pressure units remain
  disputed in the family specification. The parser leaves those values absent.
  Recorded ceilings, including zero, remain independent sample values. A valid
  NoDecTime remains NDL even when the same sample records a nonzero ceiling.
  Ceiling alone supplies neither a next-stop depth nor a stop duration, so it
  does not fabricate a stop. A TTS-only obligation remains unrepresented until
  its units are resolved.
- Gas insertion/removal events retain the recorded operation and index as vendor
  events, matching the baseline informational semantics. They do not mutate the
  header gas table or invent replacement compositions. Composition/renumbering
  rules beyond those events still require device evidence.
- The init model byte and conflicting USB product IDs are not interpreted here.
  Discovery should use independently verified transport descriptors.
- The core model has no Suunto RGBM algorithm/settings representation or named
  vendor event payload. Those fields remain in raw data.

All evidence in `tests/suunto_eonsteel.rs` is **synthetic**, generated from the
specification. It includes both HID and BLE replay, paging, multiple file chunks,
CRC retry, fingerprints/cancellation, descriptor replacement, nested groups,
extended lengths, signed temperature, nil values, pressures, enum-driven events,
setpoints, recorded nonzero/zero/absent ceilings and independent NDL, cached custom setpoint switching, gas-edit informational events and malformed data. It is not a recorded device session and does not
establish hardware or firmware compatibility. No hardware was available.
