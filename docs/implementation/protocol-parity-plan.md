# Complete protocol implementation work list

Completion requires an executable download route, reproducible parser context and
replay coverage for every documented family and each distinct wire/model variant
in the pinned DiveMate and libdivecomputer inventories. Module registration is not
completion. Hardware evidence stays separate and cannot be created by simulation.
The strict [coverage audit](../protocol-coverage.md) remains authoritative for
model/transport attestations and captured-session evidence.

Work proceeds through shared transports, family application routes, documented
model variants, cross-target validation and final source-inventory comparison.
Each unit is checked before starting dependent work. Rust compilation runs on CI
because this pod has no Rust toolchain and its free disk space is below the local
build threshold. Public commits use the managed signing API on the existing
feature branch. The [decision log](protocol-parity-decisions.tsv) records outcomes.

## Family routes

The table lists concrete browser entry points, not whole-family parity. “Pending”
means application dispatch still needs work even where a reusable session exists.
Serial API rows distinguish shared-backend checks from family replays. Native serial, HID and raw USB library backends now compile on Linux, macOS and
Windows. Linux BLE has a private D-Bus replay. IrDA, other native BLE platforms
and automatic native family dispatch remain open.

| Family | BLE application route | Serial application route | Whole-family completion |
| --- | --- | --- | --- |
| [atomics-cobalt](../spec/families/atomics-cobalt.md) | Pending / transport-dependent | Pending / transport-dependent | Open |
| [citizen-aqualand](../spec/families/citizen-aqualand.md) | Pending / transport-dependent | Implemented API; synthetic CI replay for shared backend | Open |
| [cochran-commander](../spec/families/cochran-commander.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [cressi-edy](../spec/families/cressi-edy.md) | Pending / transport-dependent | Implemented API; synthetic parser/session validation | Open |
| [cressi-goa](../spec/families/cressi-goa.md) | Implemented with GATT role discovery; synthetic CI replay passed | Implemented; synthetic cable replay passed | Open |
| [cressi-leonardo](../spec/families/cressi-leonardo.md) | Pending / transport-dependent | Implemented API; synthetic parser/session validation | Open |
| [deepblu-cosmiq](../spec/families/deepblu-cosmiq.md) | Pending / transport-dependent | Pending / transport-dependent | Open |
| [deepsix-excursion](../spec/families/deepsix-excursion.md) | Pending / transport-dependent | Pending / transport-dependent | Open |
| [diverite-nitekq](../spec/families/diverite-nitekq.md) | Pending / transport-dependent | Implemented API; synthetic CI replay for shared backend | Open |
| [divesoft-freedom](../spec/families/divesoft-freedom.md) | Implemented with GATT role discovery; synthetic CI replay passed | Pending / transport-dependent | Open |
| [divesystem-idive](../spec/families/divesystem-idive.md) | Implemented; simulated replay | Implemented; synthetic cable replay passed | Open |
| [garmin-descent](../spec/families/garmin-descent.md) | Implemented; simulated replay | Pending / transport-dependent | Open |
| [halcyon-symbios](../spec/families/halcyon-symbios.md) | Implemented; simulated replay | Pending / transport-dependent | Open |
| [hw-ostc-legacy](../spec/families/hw-ostc-legacy.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [hw-ostc3](../spec/families/hw-ostc3.md) | Implemented; synthetic CI replay passed | Implemented; synthetic cable replay passed | Open |
| [liquivision-lynx](../spec/families/liquivision-lynx.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [mares-genius](../spec/families/mares-genius.md) | Implemented; simulated replay | Implemented; synthetic cable replay passed | Open |
| [mares-iconhd](../spec/families/mares-iconhd.md) | Implemented with product/flash-size selection; synthetic CI replay passed | Implemented; synthetic cable replay passed | Open |
| [mares-nemo-puck-darwin](../spec/families/mares-nemo-puck-darwin.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [mclean-extreme](../spec/families/mclean-extreme.md) | Experimental mapping; synthetic CI replay passed | Implemented API; synthetic CI replay for shared backend | Open |
| [oceans-s1](../spec/families/oceans-s1.md) | Pending / transport-dependent | Pending / transport-dependent | Open |
| [pelagic-atom2](../spec/families/pelagic-atom2.md) | Implemented; simulated replay | Implemented API; synthetic CI replay for shared backend | Open |
| [pelagic-i330r](../spec/families/pelagic-i330r.md) | Implemented with PIN callback; synthetic CI replay passed | Pending / transport-dependent | Open |
| [pelagic-veo250](../spec/families/pelagic-veo250.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [pelagic-vtpro](../spec/families/pelagic-vtpro.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [reefnet-sensus](../spec/families/reefnet-sensus.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [seac-screen](../spec/families/seac-screen.md) | Implemented with GATT role discovery; synthetic CI replay passed | Implemented; synthetic cable replay passed | Open |
| [shearwater](../spec/families/shearwater.md) | Implemented; simulated replay | Implemented; synthetic cable replay passed | Open |
| [sporasub-sp2](../spec/families/sporasub-sp2.md) | Pending / transport-dependent | Implemented API; synthetic parser/session validation | Open |
| [suunto-d9](../spec/families/suunto-d9.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [suunto-eonsteel](../spec/families/suunto-eonsteel.md) | Implemented; simulated replay | Pending / transport-dependent | Open |
| [suunto-solution-eon](../spec/families/suunto-solution-eon.md) | Pending / transport-dependent | Implemented API; synthetic parser/session validation | Open |
| [suunto-vyper](../spec/families/suunto-vyper.md) | Pending / transport-dependent | Implemented API; synthetic parser/session validation | Open |
| [tecdiving-divecomputereu](../spec/families/tecdiving-divecomputereu.md) | Pending / transport-dependent | Implemented API; synthetic CI replay for shared backend | Open |
| [tusa-dc-solar-link](../spec/families/tusa-dc-solar-link.md) | Implemented; synthetic CI replay passed | Pending / transport-dependent | Open |
| [uwatec-aladin-memomouse](../spec/families/uwatec-aladin-memomouse.md) | Pending / transport-dependent | Implemented; synthetic cable replay passed | Open |
| [uwatec-smart](../spec/families/uwatec-smart.md) | Implemented; simulated replay | Implemented; synthetic cable replay passed | Open |
| [xdeep-black](../spec/families/xdeep-black.md) | Pending / transport-dependent | Pending / transport-dependent | Open |
| [zeagle-n2ition3](../spec/families/zeagle-n2ition3.md) | Pending / transport-dependent | Implemented API; synthetic CI replay for shared backend | Open |

## Remaining shared work

- [x] Web Serial framing, line control, timeouts, cleanup and application UI.
- [x] WebUSB control/bulk and WebHID reports with concrete family dispatch.
- [ ] Native serial, BLE, HID, raw USB, SPP and IrDA backends.
- [ ] Remaining BLE routes and any GATT discovery needed for uncertain roles.
- [x] Mounted-file browser imports for Garmin, Divesoft and Black.
- [ ] Direct USB storage and MTP integration. Read-only standard PTP/MTP over
  selected duplex bulk endpoints now implements `FileStore`; automatic interface
  selection, application dispatch and hardware verification remain open. Native
  SCSI sectors and read-only FAT12/16/32 traversal now provide an explicit
  partition route for Garmin, Divesoft and Black file downloaders.
- [ ] All remaining model-specific layouts and alternative download streams.
- [ ] Parser snapshot and fuzz entry points for every parser and frame decoder.
- [ ] Full clean-room inventory comparison and cross-target validation.

Captured hardware sessions and unresolved factual questions are tracked explicitly;
they must not be hidden by weakening the completeness gate.

USB HID browser routes for known Suunto EON-family and Uwatec Smart identities
passed synthetic report, filesystem, backup and chooser tests in commit 6917910.
Native HID now compiles on Linux, macOS and Windows with synthetic lifecycle tests.
Devices without established USB identities remain open. Browser
folder imports for Garmin, Divesoft and Black passed real-Wasm synthetic tests
and portability checks in commit 0028dd3.

Atomic Cobalt now has a WebUSB application route with explicit density,
short-transfer and logbook policies, plus synthetic USB lifecycle and backup tests.
Synthetic WebUSB and browser chooser tests passed in commit 3ebb9e8. Native raw USB now compiles on Linux, macOS and Windows; device traffic remains unverified.

Validation at commit 291e625 passed all four workflows, including Linux/macOS/Windows
portability, licence checks, no_std, 167 real-Wasm browser tests, private BlueZ D-Bus
replay and a 10,000-iteration combined parser fuzz smoke test. All 39 groups have
named parser fuzz targets; 24 exposed framing APIs now have additional targets,
with their compilation and smoke run pending. Private session framing, recorded
corpora, native Windows/macOS BLE and the other unchecked work remain open.

React Pro White now routes Atom2 records to the existing Veo parser. i450T's
alternate freedive logbook has an explicit library selector, a pure parser and a
separate experimental browser serial choice. Saved backups retain the selected
logbook, so primary and alternate formats are not inferred from record bytes.
The alternate ring is single-source and still needs captured-device confirmation.
