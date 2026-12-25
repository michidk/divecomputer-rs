# McLean Extreme

Original framed stream implementation from the project's family specification.
`Session` reads identity/configuration and downloads validated header/profile frames
newest first, supports fingerprints and callback cancellation, poisons failures, and
sends the close command even after failure. Serial bytes stay opaque.

`parse` validates version, count, gases, mode, density and calendar values. It converts
header absolute pressure using the recorded density/surface pressure and preserves
sample depth, temperature, gas switches and CCR setpoints. The core frame codec is
shared with Tecdiving, including bounded startup noise and length-before-allocation
validation.

Three synthetic tests cover published command vectors, fragmented profile replies,
corruption, parser truncation and failed-session close. They are not hardware captures.
No concrete native SPP/serial backend or browser BLE route is claimed. The specification
marks characteristic UUIDs/write behavior uncertain, so the host must supply a verified
stream adapter. Configuration writes and clock setting are not exposed yet.
