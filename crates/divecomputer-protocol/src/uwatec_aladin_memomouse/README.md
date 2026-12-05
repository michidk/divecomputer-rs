# Uwatec Aladin / Memomouse

Configured serial transfers reverse wire bits, validate checksums and outer/inner packet geometry, bound retries and allocation, extract newest-first records and lower DTR after transfers. The shared parser requires explicit local host/device clock correlation and preserves half-second differences.

Host waiting is deliberately bounded. Correlation must be captured at transfer start by the host. Unmapped fixed-profile bytes and per-minute fields remain in the original record. The transport crate supplies native serial and browser Web Serial backends through core serial traits. Hardware replay remains pending.

The integration tests in `../../tests/uwatec_aladin_memomouse.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.
