# VT Pro

Enable `pelagic-vtpro`, which enables `pelagic-veo250` for their shared legacy Pelagic cable engine. `VtPro<S, C>` uses core `ByteStream` and `Clock`; it has no runtime or platform dependencies and works with `no_std` plus `alloc`.

Before `connect`, configure 9600 baud, 8N1, no flow control, DTR high, RTS low for 100 ms and then high. Wait 100 ms, or 1000 ms for Aeris 500 AI. Pass `Some(Model::Ai500)` for its INTR cable mode; otherwise version matching selects the MOD model. `identify(true)` calibrates with a nine-second timeout, verifies version and model, and decodes the S0 or S2 serial. `download` takes an optional eight-byte fingerprint, cancellation and consumer callbacks. `close` checks the documented quit reply and returns the stream; callers should close after a download error, cancellation or consumer stop. `into_inner` recovers the stream without a command.

Downloads support the L-32A and L-32W memory rings and Aeris 500 AI's dedicated index command. The index entries arrive oldest first, so fingerprint matching discards earlier collected entries before reversing delivery. Page numbers use big-endian order. Checksums use core sum8 or nibble-sum algorithms. Bounds, entry alignment and profile ring occupancy are checked. Protocol/timeout failures retry twice. Cancellation is cooperative between page groups and callbacks.

`parse` handles documented VT Pro and 500 AI record variants, including local calendars, gas, start/end tank pressures, footer depth, temperature and deco samples. Fixed-interval samples share minute timestamps; excess samples are skipped. Depth-based samples are distributed across their minute. Backward timestamps and jumps greater than one minute are errors. Per-sample tank pressure has no documented encoding and is not invented.

Evidence comes from `docs/spec/families/pelagic-vtpro.md` and `pelagic-common.md`. `tests/pelagic_vtpro.rs` has synthetic fragmented MOD/INTR sessions, calibration, indexed and memory logbooks, incremental download, cancellation, quit and parser boundary/timing checks. There are no hardware captures. The disputed extra cable ACK is rejected, the unknown calibration payload byte is preserved only by validation of documented status, and the uncertain 500 AI year base follows the specification.

`VtPro::open` performs serial configuration and the documented DTR/RTS reset itself when the stream implements core `SerialControl`. `connect` remains available for callers that configure the cable externally.
