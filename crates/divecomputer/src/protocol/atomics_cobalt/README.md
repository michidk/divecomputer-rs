# Atomic Aquatics Cobalt

Feature: `atomics-cobalt`. The runtime-independent session uses core `ControlTransfer` and
`BulkTransfer`; no concrete USB stack is imported. The caller selects configuration 1,
interface 0 and a bulk IN endpoint. Endpoint selection is disputed, so it stays in the
backend. `Session::new(transport, ShortTransfer::AnyShort)` uses 8192-byte requests and
short-transfer termination. Select `Continue64` explicitly for host stacks that finish
bulk reads at full-speed packet boundaries. Responses are bounded by the larger model's
documented capacity plus its checksum. Dropped/failed USB requests require reconnect.

`identify` validates the version checksum and serial digits and preserves both firmware
words without interpreting their split. `download(log, fingerprint, cancelled, callback)`
handles normal and simulator logs, validates sum16, recognizes the end marker, and stops
before the next record on cancellation, fingerprint match or callback break. `close`
returns the transport for backend cleanup. The 16384-record ceiling is a host safety bound.

`parse(data, &Context::new(density_kg_m3)?)` parses checksum-stripped blobs. Density is
explicit: 1025 kg/m³ is the reference assumption, not a recorded device field. The parser
checks tables, dates, gas identifiers, fractions and transmitter selection; maps tank and
ambient pressure, Fahrenheit temperature, gas switches and NDL; and preserves warning
flags as vendor events. Decompression flags without recorded stop depth/time remain
vendor events, with no fabricated stop. Conflicting tank-volume units and unknown switch
records stay in the original raw bytes. Trailing bytes are permitted by the documented
minimum-size rule.

Synthetic tests cover version/checksum vectors, real vendor request sequencing through a
mock USB transport, normal/simulator incremental stops, samples and malformed records.
They are not captures. Hardware validation, capture-derived snapshots and fuzz-run
evidence remain outstanding.

Facts: [family specification](https://michidk.github.io/divecomputer-rs/spec/families/atomics-cobalt.html).
No external implementation source was read or translated.
