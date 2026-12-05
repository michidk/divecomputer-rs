# Oceans S1

PacketLink session with bounded XMODEM-512 block assembly, sequence/complement and CRC checks, ACK/EOT handling, incremental downloads and failure poisoning. The pure text parser bounds continuation expansion and preserves unknown event masks.

BLE characteristic UUIDs and a concrete host carriage remain unconfirmed.

The integration tests in `../../tests/oceans_s1.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.
