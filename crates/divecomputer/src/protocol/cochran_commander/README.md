# Cochran Commander and EMC

Feature: `cochran-commander`. `Session` requires core `SerialControl`, so a backend cannot
silently ignore the protocol's baud/framing/BREAK operations. Each read waits 550 ms,
configures 9600 8N2, sends a 16-ms BREAK, purges, validates the AA heartbeat, and sends
command bytes separately with 16-ms pacing. High-speed reads wait 45 ms and switch to
115200 or 850000 as selected by the identified model. Two retries follow timeout/framing
failures. The TM remains at 9600. `identify` checks both documented ID locations as needed
and verifies the caller-selected model. `configuration`, `dump` and `download` retain raw
bytes; cancellation/drop is supported and failed or interrupted reads require reconnect.
`close` returns backend resources. There is no invented shutdown command.

`extract(config, image, context, fingerprint)` handles each memory geometry and byte order,
newest-first entries, relative pointers, flash erase reserve, profile capacity, missing end
pointers and header-only fallback for lost profiles. TM scrambled entries use the documented
dive-number/index validation. `Context::tm_head` selects its disputed write-head encoding.
The dump starts at the model's logbook base, so TM images do not need a fabricated prefix.

`parse(data, &context)` decodes headers, gases and delta profiles, temperature changes,
ceiling/deco and gas events. Unclosed dives discard a consistent suffix of known surface
records and stop at documented markers; unreliable summary values stay absent. The
`TickEpoch` option selects either published tick-counter interpretation or leaves the date
absent by default. Two-digit field dates remain local and have no guessed zone. Uncertain
EMC cycle meanings stay raw by default; choose `EmcCycle::Interpret` to decode the described
NDL/stop cycle. Ceiling events retain their 10-foot changes across samples,
starting absent until an event establishes a value. Decompression begin/end events
control stop state; the end event explicitly clears the ceiling to zero. TM
ceiling events establish only a ceiling; no next-stop depth or duration is inferred.
Commander/EMC event durations and interpreted EMC cycle durations remain recorded
values, including an explicit zero duration. Conductivity-derived density and altitude-derived pressure are assumptions,
so neither is fabricated as a measured field. Unknown events remain vendor events.

Synthetic tests replay identification, both config pages and a complete Commander memory
download, asserting per-byte commands, BREAK and the high-speed switch. They cover model
IDs, command vectors, fingerprints, epoch choices, persistent/cleared ceilings,
actual stop durations, trailing ceiling decreases after deco end, EMC cycle NDL and malformed profiles/pointers. They
are not hardware captures. Physical device checks, capture-derived snapshots and fuzz-run
evidence remain outstanding.

Facts: [family specification](https://michidk.github.io/divecomputer-rs/spec/families/cochran-commander.html).
No external implementation source was read or translated.
