# Protocol parser fuzzing

Every one of the 39 specification groups has a named honggfuzz target. The shared
harness constructs the same typed `registry::Parser` used by library callers.
Eight input bytes select synthetic model and interpretation context; the remaining
bytes are passed unchanged to the parser, capped at 64 KiB. Invalid records are
expected errors. Panics, sanitizer findings and excessive resource use are failures.

Install `honggfuzz`, enter the `fuzz` directory, then run
`cargo +nightly hfuzz run suunto-d9`, or `cargo +nightly hfuzz run all-parsers` to choose a family with an extra selector byte.
Use `HFUZZ_RUN_ARGS="-F 65544"` for full-sized family inputs. CI compiles every named target,
checks that all families have reachable typed contexts and runs 10,000 bounded
mutations through the combined target. The smoke run is not an exhaustive audit.

The fuzz workspace is separate from published crates and has its own lockfile.
Its honggfuzz dependency offers MIT/Apache-2.0/Unlicense alternatives.
The repository licence policy rejects libFuzzer's bundled NCSA code. CI checks the same licence policy.
Corpora, crashes and target output are ignored. Save a reproducible crash as a
small regression fixture with its provenance before fixing a parser bug.

Contexts and initial inputs are synthetic. Firmware coverage is incomplete, and
no capture-derived corpus or hardware compatibility is claimed.

There are also 25 named framing targets under `frame-*`, plus `all-frames`.
Three leading bytes select expected commands, response counts and directions.
Every decoder receives arbitrary unchanged bytes. SIR, COBS, SLIP and shared XMODEM
frames additionally assert encoder/decoder round trips. CI runs a separate bounded
smoke test over all 25 decoders. This covers the exposed pure framing APIs;
private framing inside asynchronous family sessions still needs fuzz replay entry
points. The separate parser targets do not cover those sessions.
