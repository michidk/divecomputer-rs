# Veo 250

Enable `pelagic-veo250`. `Veo250<S, C>` uses core `ByteStream` and `Clock`, without a runtime or operating system dependency. The library is `no_std` with `alloc` and forbids unsafe code.

Configure 9600 baud, 8N1 and no flow control before `connect`. Hold DTR high, pulse RTS low for 100 ms, raise RTS and wait another 100 ms. `connect` initialises the cable. An entirely absent cable response is accepted; a partial response or a different signature is an error. `identify` verifies the version, device model and S1 serial. `download` accepts an optional eight-byte fingerprint, cancellation callback and raw-dive consumer. It delivers newest dives first and stops at the stored fingerprint. `close` sends quit and returns the stream. Call it after a download error or cancellation; `into_inner` allows recovery without a command.

`parse` is pure and accepts the eight-byte logbook entry followed by the profile. It supports every documented Veo format variant, including React Pro White records downloaded through Atom2. It decodes the local calendar, gas, duration, sample depth, temperature and decompression information. The documented model-specific year formula remains uncertain and is applied explicitly.

The checked page codec and legacy cable engine live in `common.rs` and are reused by VT Pro. Generic byte access, exact reads and ring arithmetic delegate to core. Commands retry timeout/protocol failures twice. Checksum verification covers every page and trailer. Profile bounds, ring occupancy, entry alignment and fingerprints are checked before delivery. Cancellation is cooperative between page groups and callbacks.

Evidence comes from `docs/spec/families/pelagic-veo250.md` and `pelagic-common.md`. `tests/pelagic_veo250.rs` replays synthetic cable/version/memory/quit traffic, fragmented reads, ring ordering, incremental download and cancellation, and checks malformed parser/codec input. These tests are not hardware recordings and do not establish compatibility with physical devices. The disputed cable-ACK variant is rejected instead of guessed. Unknown header/footer fields are not interpreted.

`Veo250::open` performs serial configuration and the documented DTR/RTS reset itself when the stream implements core `SerialControl`. `connect` remains available for callers that configure the cable externally.
