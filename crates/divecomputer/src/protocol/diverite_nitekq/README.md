# Dive Rite NiTek Q

Clean-room implementation of the [NiTek Q factual specification](https://michidk.github.io/divecomputer-rs/spec/families/diverite-nitekq.html).

`Session::open` configures a core `SerialControl` adapter to 9600 baud, 8N1, waits 100 ms, purges input and sends the `H` handshake. It exposes the serial and complete 32-byte identity response. The session uses the core `Clock` and byte-stream traits and does not depend on an async runtime or native backend.

`dump` performs `U`, `R`, then 128 `B` commands. `MemoryImage` retains the complete 258-byte `U` reply, the 32 KiB memory and all 128 pairs of unknown block-checksum bytes. The checksum algorithm is unknown, so these bytes are evidence for future work and are never reported as validated. `download` returns that same evidence image and emits complete records newest first. It stops before a matching six-byte fingerprint or after a callback breaks. Whole-memory transfer and extraction precede callbacks. A failed wire operation prevents reuse; `close` remains available to send `D` and return the adapter. Callers must explicitly await close after errors or callback cancellation. Dropping an async future cannot send an exit command.

`extract` validates memory size, logbook/profile pointers and the cumulative ring occupancy. It handles wrap and up to ten reachable dives. Equal profile pointers mean an empty range, following the documented half-open extraction rule. Raw records contain the six-byte date followed by the exact chronological profile.

`parse` handles settings, OC/CC tags, distinct gas changes, metric and imperial depths, CCR ppO2 and elapsed time. It rejects samples before settings/mode, invalid dates, incomplete or unknown tags, zero intervals, impossible gas compositions and more than seven distinct mixes. It consumes CC ppO2 as part of the sample, including `FF`, so that value cannot become a false tag. Remaining settings/identity bytes stay in the original raw data. No temperature, time zone or undocumented identity fields are inferred.

Synthetic tests replay all 128 blocks with one-byte fragmentation and retain deliberately arbitrary checksum values. They cover unit conversion, OC/CC samples, `FF` ppO2, ring wrap, fingerprints, callback cancellation, malformed tags/settings/gases/dates and pointers. They use no hardware captures and do not establish physical-device compatibility. The module and `diverite-nitekq` feature require registration in the protocol crate.
