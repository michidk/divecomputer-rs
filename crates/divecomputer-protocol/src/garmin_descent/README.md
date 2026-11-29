# Garmin Descent FIT / GFDI

Original no_std FIT definition decoder validates file/header CRCs, endian layouts, developer-field sizes and compressed timestamps. Activity parsing maps dive metadata, gases, sticky profile fields and events. GFDI performs the documented V0/V1 handshake, acknowledges unsolicited messages, validates offsets and running CRC, and includes the final directory entry. Mounted file download sorts actual FIT content timestamps.

Multiple apnea dives remain one activity. Tank-pod mapping, local-time correlation, additional FIT metadata and CCR setpoint alerts remain incomplete. Newer authenticated/multilink GFDI and compressed transfers are unsupported. FileStore is not a concrete USB/MTP backend.

The integration tests in `../../tests/garmin_descent.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.
