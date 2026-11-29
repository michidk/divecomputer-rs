# ReefNet Sensus

Original Rust implementation from the project's ReefNet specification. `Session::open`
configures the serial link and validates the original, Pro or Ultra handshake.
`download` checks memory checksums, extracts complete records newest first, stops
callbacks at a timestamp fingerprint, and prevents session reuse. `close` sends the
original model's required cancel byte when it is waiting for a decision.

Ultra validates page numbers, prompts and CRCs, rejects two corrupt page copies before
failing the third, and stops at erased older pages. It currently transfers memory before
checking fingerprints or callback cancellation. It does not expose USER writes, sensing,
or recording-parameter changes. Pro uses repeated zero-byte wake rather than BREAK.

`parse` requires `ParseOptions` with the saved handshake clock and host local date-time.
It supports the original's 17 shallow sample terminator, Pro packed depth/temperature,
and Ultra pressure/temperature records. Calendar correlation and physical assumptions
are explicit. The parser rejects truncated records, invalid intervals, invalid Ultra
parameters and impossible clock correlations. Corrupt memory scans have a bounded work
budget. Raw bytes and four-byte timestamp fingerprints remain available to callers.

Three synthetic integration tests replay cancel, full Pro memory and Ultra CRC retries,
and check clock correlation, units, truncation and session reuse. They are generated
from specification facts, not recordings. No physical device, native serial backend,
recorded-session snapshot or fuzz-run evidence is claimed. Reconnect after errors.
