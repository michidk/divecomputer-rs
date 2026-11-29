# Protocol integration review

A fresh reviewer inspected the six newest protocol families, core COBS/framing/storage,
the typed registry and browser metadata/dispatch. Pelagic Atom2 addressing and parsing,
Halcyon transfers and Cressi/Zeagle shared parsing were spot-checked. This was a source
review, with a small Bun chooser-filter check. It did not verify hardware compatibility
or exhaustively review every inherited family and fixture.

The review identified five P2 defects:

1. Garmin event 57 accepted absent or FIT-invalid gas indices as index zero.
2. Aladin and Memomouse shared an untagged session type, allowing the wrong download
   method to send commands on a differently configured serial link.
3. Divesoft delimiter-only traffic bypassed frame-size and preamble-noise bounds.
4. Garmin accepted absent helium as zero and absent/unknown gas mode as open circuit.
5. The default browser chooser omitted the registered Halcyon service, excluding
   documented numeric device names.

Regression tests cover each finding. Fix verification and the final suite results are
recorded in the decision ledger. No independent second review is implied.

The reviewer explicitly set aside full model/transport parity, native backend coverage,
fuzz coverage and recorded-device evidence because those remain documented open work.
Hardware downloads, timing and MTUs require actual devices. The disputed Solar Link,
XDeep and Divesoft interpretations remain explicit caller policies. Garmin directory
dates versus FIT start dates require captures before asserting a device-specific defect.
Licensing review was limited to the supplied clean-room instructions and local sources.
