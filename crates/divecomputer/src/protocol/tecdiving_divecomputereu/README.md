# Tecdiving DiveComputer.eu

Original serial/SPP implementation from the family specification. `Session::connect`
validates identity. `download` validates logbook lengths, requests newest-first records,
checks the seven-byte header summary against the logbook, and enforces a host sample
limit before accumulating profiles. Fingerprints stop before requesting known dives;
callback cancellation prevents the next request. Failures poison the session. `close`
sends exit even after a failure.

`parse` validates sample counts and local calendars and preserves fractional header
depths, signed temperatures, sample ppO2 and setpoints. Undocumented gas/mode fields stay
absent. Original record bytes remain available through `RawDive`.

Two synthetic tests exercise big-endian parsing, complete command/response downloads,
identity, summary fingerprints and truncations. No physical device, capture-derived
snapshot, native serial/SPP backend or fuzz-run evidence is claimed. Configure the
actual serial backend for 115200 8N1 externally. Clock setting is not documented.
