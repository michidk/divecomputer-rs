# XDeep / Genz Black

FileStore download scans LBDATA and validates safe path components, sorts summary timestamps and fetches profiles only when delivered. SUMMARY.BIN and LOGBOOK.BIN remain separate exact byte arrays. The tagged parser groups equal ticks before applying temperature.

Tick units require the explicit Timing policy. FileStore is host-provided mounted-directory access, not a SCSI/FAT or MTP backend.

The integration tests in `../../tests/xdeep_black.rs` use specification-derived synthetic fixtures. They are not recorded device traffic. Native compilation and synthetic tests are exercised during integration; no hardware verification or complete model/transport parity is claimed.

Protocol facts come from the corresponding family specification in `docs/spec/families/`. The Rust source was written independently from those facts.
