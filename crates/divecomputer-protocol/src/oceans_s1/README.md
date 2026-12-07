# Oceans S1

UnacknowledgedPacketLink session with bounded XMODEM-512 block assembly, sequence/complement and CRC checks, ACK/EOT handling, incremental downloads and failure poisoning. The pure text parser bounds continuation expansion and preserves unknown event masks.

The browser uses the vendor-app Nordic UART service and exact characteristic roles.
Commands use acknowledged writes; XMODEM control bytes use writes without response.
Command lines and bulk blocks may span notifications, and command writes are chunked
to the host packet limit. LF is required for command replies, with a 256-byte bound.
The browser parser caps sample expansion at 100,000 samples per dive.

The GATT mapping is likely, based on the pinned mirrored vendor app in the family
specification. No physical S1 capture confirms it. Download padding and retry behaviour
remain unresolved; unsupported padding is rejected rather than silently removed.

The integration tests in `../../tests/oceans_s1.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.
