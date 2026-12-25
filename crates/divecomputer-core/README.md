# divecomputer-core

Shared building blocks for dive computer protocols, part of
[divecomputer-rs](https://github.com/michidk/divecomputer-rs).

For application development, use the [`divecomputer` facade](https://github.com/michidk/divecomputer-rs/tree/main/crates/divecomputer).
It re-exports this crate's dive model, units and transport traits, alongside optional
protocols, backends and exporters. This crate supplies their shared implementation.

[crates.io](https://crates.io/crates/divecomputer-core) ·
[API documentation](https://docs.rs/divecomputer-core)

It provides:

- every checksum and CRC used by dive computers, each named after its entry in the
  [checksum catalogue](https://michidk.github.io/divecomputer-rs/spec/common/checksums.html)
- SLIP framing
- the `Error` type shared by transports and protocols
- the transport traits protocols are written against: `ByteStream`, `PacketLink`, `Clock`
- read-only FAT12/16/32 file traversal over the `BlockDevice` trait, plus standard MTP metadata decoding
- `RawDive`, a downloaded dive with its fingerprint
- the parsed dive model (`dive::Dive`: header, gas mixes, tanks, samples, events) and the
  unit newtypes in `units` (metres, °C, bar, gas percent)

| Feature | Effect |
| --- | --- |
| `serde` | `serde::Serialize` for the dive model; times as milliseconds, `start` as an ISO 8601 local date-time |

The crate is `no_std`, has no platform dependencies and runs natively, on embedded
targets and in WebAssembly.

```rust
use divecomputer_core::checksum::{CRC_16_XMODEM, Xor8};

assert_eq!(CRC_16_XMODEM.checksum(b"123456789"), 0x31C3);
assert_eq!(Xor8::of(&[0x05, 0x00, 0x16, 0x14]).value(), 0x07);
```

Licensed under either of Apache License, Version 2.0 or MIT license at your option.

## Read-only FAT access

`transport::storage::fat::Fat::open(device, partition_start, limits)` implements
`FileStore` over a selected partition on any `BlockDevice`. Use
`Limits::new(directory_bytes, entries, chain_clusters)` to bound directory scans
and chain traversal. The block size must be 512, 1024, 2048 or 4096 bytes.

The reader supports FAT12/16 fixed roots, FAT32 cluster roots and active FAT
selection, ASCII 8.3 names and validated UTF-16 long names. Lookup folds ASCII
case. Long-name entries retain the long name; their 8.3 alias is not a second
lookup key. OEM short-name code pages, exFAT and partition-table discovery are
unsupported. Every traversed file chain is validated through its end marker,
including unused preallocated clusters, under the configured cluster limit.
The host must prevent concurrent changes to the volume. Pass a borrowed block
backend to retain transport cleanup on failure or cancellation.
