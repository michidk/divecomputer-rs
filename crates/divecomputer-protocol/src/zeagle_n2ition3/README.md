# Zeagle N2iTiON3

Configured serial session checks command echoes, STX/ETX and sum8, reads 32 KiB memory, extracts the logbook/profile rings and uses shared Cressi nibble decoding with Zeagle-specific data fields.

Fingerprint and callback stopping occur after the complete memory transfer. Hardware behavior and native serial access remain unverified.

The integration tests in `../../tests/zeagle_n2ition3.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.
