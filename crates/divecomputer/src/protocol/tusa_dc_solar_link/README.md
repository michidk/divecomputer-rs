# Tusa Solar Link / Scubapro Z1

ControlLink supplies the distinct control characteristic. The session bounds encoded and decoded replies, validates index geometry and date matching, and poisons failed downloads. The parser requires explicit model and marker policy.

The specification is provisional. Index offset is required from the caller; header depth, temperature and duration interpretations need device captures. This is not a compatibility claim.

The integration tests in `../../tests/tusa_dc_solar_link.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.


`AuxiliaryLink` accepts the core `AuxiliaryPacketLink` capability. Native BLE and
Web Bluetooth provide this capability with a single ordered data/control inbox.
Hosts must subscribe both characteristics before starting a session and retain
the connection for awaited cleanup. Native Linux replay tests use a synthetic
D-Bus service and preserve notifications emitted while subscriptions are starting;
no hardware verification is implied.
