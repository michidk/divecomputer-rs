# Liquivision Xen, Xeo, Lynx and Kaon

Feature: `liquivision-lynx`. `Context::new(model, key, sample_layout, xen_crc)` validates a
known INFO model/key pair. Extended sample lengths are explicit: the specification says
both 16 total bytes and 14 bytes beyond the four known bytes. Select `Extended16` or
`Extended18` using evidence from the device. Xen's disputed CRC coverage is likewise an
explicit `XenCrc` option. The unsupported earliest Xen firmware is rejected; INFO keys
are never replaced silently with fallback keys.

`Session::open_serial` applies 9600 8N1 with DTR/RTS low. `identify` sends 6000 AA wake bytes,
then INFO/MOREINFO; replies retain unknown identity words. Twelve-character commands have
fixed envelopes and CRC-16/IBM-3740 checks. Optional 10-ms command-byte pacing is explicit.
Two retries follow timeout/framing failures. `dump` reads aligned 1-KiB segments with
cancellation between requests. `download` walks the logbook backwards, skipping page
padding, validating firmware-seeded CRC-32/BZIP2, and wrapping profiles. Fingerprints are
the original header CRCs; raw headers remain unchanged. `finish` sends FINISH without a
reply, including after a failed transfer. `into_inner` returns backend resources.

`parse(data, &context)` checks counts, dates, modes and event boundaries. It decodes depth,
temperature, gas mixes/switches, setpoints, bookmarks and transmitter pressures. Event
values apply to the next sample. Unknown timestamps and extended sample bytes stay raw.
Deco-stop events set the next-stop depth for following samples until another event
changes or clears it. Stop duration remains absent because the record contains only
depth. Zero clears the stop without inventing an NDL value. These events also retain
their raw value as vendor events; they do not populate the separate ceiling field.
RGBM and incomplete GF settings remain raw. The optional DOWNLOADGASX strategy is not required by the implemented
pointer-driven download and its payload is not guessed.

Synthetic tests replay all 2048 memory segment reads plus wake/INFO/MOREINFO/FINISH, verify
CRC vectors, parse sample/event fields and reject malformed inputs. They are not hardware
captures. Device validation, capture-derived snapshots and fuzz-run evidence remain
outstanding.

Facts: [family specification](https://michidk.github.io/divecomputer-rs/spec/families/liquivision-lynx.html).
No external implementation source was read or translated.
