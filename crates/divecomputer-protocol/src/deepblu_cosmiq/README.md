# COSMIQ implementation evidence

The implementation follows `docs/spec/families/deepblu-cosmiq.md` and is original
Rust. Public host documentation and implementations were consulted only for BLE
UUID and role facts, as listed in the specification references. No external code,
comments, identifiers or prose were copied or translated.
The framing, sequential session and parser use only `core`, `alloc` and the
workspace's existing core and civil-time APIs.

The integration tests in `tests/deepblu_cosmiq.rs` construct synthetic byte-stream
sessions from the specification. They are not device captures. The three host
request strings in the framing test are worked examples from the specification.
There are no captured COSMIQ replay fixtures or hardware verification yet.

The caller must provide an already connected `ByteStream`. The browser adapter
uses the documented BLE service and discovers unique writable and notifying
characteristics within it. It limits writes to 20 bytes. Public service evidence
is likely; the exact published characteristic UUIDs apply to Cosmiq 5 hardware
and are not assumed for older COSMIQ+ devices. The browser tests exercise synthetic
GATT traffic, fragmented and coalesced lines, fingerprints, backups and cleanup.
Unknown header fields, firmware variants, set-time status semantics and actual
hardware downloads remain unconfirmed.
The parser emits only documented fields. Density defaults to 1025 kg/m³ or can be
supplied explicitly; the assumed density is not labeled a recorded device setting.

The browser selects COSMIQ automatically only for its documented case-insensitive
`COSMIQ` advertised name. Generic Nordic UART devices are excluded from standalone
service filters and do not receive COSMIQ commands through automatic routing.
