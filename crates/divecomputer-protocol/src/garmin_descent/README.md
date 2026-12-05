# Garmin Descent FIT / GFDI

Original no_std FIT definition decoder validates file/header CRCs, endian layouts, developer-field sizes and compressed timestamps. Activity parsing maps dive metadata, gases, sticky profile fields and events. GFDI performs the documented V0/V1 handshake, acknowledges unsolicited messages, validates offsets and running CRC, and includes the final directory entry. Mounted file download sorts actual FIT content timestamps.

Multiple apnea dives remain one activity. Tank pods map by their recorded sensor IDs, with configured pod ordering, names, pressure samples and summary pressures. Local wall-clock time uses activity correlation ahead of timestamp-correlation messages while preserving UTC elapsed sample times. CCR low/high setpoints follow alert changes and bailout transitions. Record heart rates populate common samples in beats per minute. Device-settings clock arrays supply a lower-priority zone by their explicit active slot and shared system-time origin. Additional FIT metadata remains incomplete. Newer authenticated/multilink GFDI and compressed transfers are unsupported. The transport crate supplies read-only mounted-file, SCSI and MTP backends; device/interface selection and hardware validation remain open.

The integration tests in `../../tests/garmin_descent.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.
