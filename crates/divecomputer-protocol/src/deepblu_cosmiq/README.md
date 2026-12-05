# COSMIQ implementation evidence

The implementation follows `docs/spec/families/deepblu-cosmiq.md` and is original
Rust. No implementation source from another project was consulted or translated.
The framing, sequential session and parser use only `core`, `alloc` and the
workspace's existing core and civil-time APIs.

The integration tests in `tests/deepblu_cosmiq.rs` construct synthetic byte-stream
sessions from the specification. They are not device captures. The three host
request strings in the framing test are worked examples from the specification.
There are no captured COSMIQ replay fixtures or hardware verification yet.

The caller must provide an already connected `ByteStream`. The implementation
makes no BLE UUID assumption. UUIDs, unknown header fields, firmware variants,
set-time status semantics and real hardware behavior remain unconfirmed.
The parser emits only documented fields. Density defaults to 1025 kg/m³ or can be
supplied explicitly; the assumed density is not labeled a recorded device setting.
