# Divesoft Freedom / Liberty

BLE byte stuffing, CRC-protected fragments, sequence checks, compression rejection, list pagination, opaque fingerprints and checked dive downloads. The parser validates v1/v2 DLF headers and maps established point, sensor, gas, position and configuration fields.

PointTail explicitly selects the disputed point-tail interpretation. The core model cannot represent a ceiling with unknown stop duration, so that stop remains absent. Tank integration and firmware gas-ID repair are incomplete. Mounted DLF downloads are available through `download_files` and the core `FileStore` trait, with case-insensitive discovery, bounds, timestamp filtering, cancellation and change detection. The native `files::MountedFiles` backend supplies read-only mounted access. Concrete BLE characteristic discovery and MTP remain pending. File fingerprints use the header timestamp, separately from BLE fingerprints.

The integration tests in `../../tests/divesoft_freedom.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.
