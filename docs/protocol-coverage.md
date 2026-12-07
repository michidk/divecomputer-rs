# Protocol coverage audit

All 39 audited specification groups now have registered Rust modules and synthetic
integration tests. No group has complete model, concrete transport and recorded-device
session evidence. The strict coverage command must continue to fail until those
requirements are met.

The inventory is dated 2026-11-29 and starts at commit
`8f3a725b7bf607fe4960d8e017ed9c4a0b0d4f43`. The machine inventory records current source
and test locations separately from the reviewed evidence required by the strict gate.
A registered module is not proof of every model or advertised transport route.

Current integration includes native workspace tests, strict Clippy, browser Wasm
compilation and simulated device sessions. The common model now retains recorded ceilings
independently of next stops and permits unknown stop durations. EON, Divesoft,
Cochran and Symbios preserve ceilings; Liquivision, Garmin and APOS4 retain
depth-only next stops. Symbios ceiling units still follow the documented assumed
metre scale. DiveJSON receives positive true ceilings; next-stop depths are not
substituted, and UDDF still cannot carry a ceiling without inventing a stop duration. A user reports a completed i770R browser
download. A supplied incomplete raw backup reproduces nine i770R parser failures.
The parser now decodes that device's binary surface-interval seconds, and actual
rebuilt Wasm parses all 38 received records. The private backup is not a public
fixture or a complete wire-session trace. The later Bluetooth disconnect remains
unexplained. No firmware-specific hardware attestation is claimed. Individual module READMEs describe unsupported layouts, unresolved
units and required caller policies. Native serial, HID and raw USB library backends compile on Linux, macOS and Windows.
Linux BlueZ BLE has synthetic D-Bus replay coverage. Windows/macOS BLE UART
backends now have source and synthetic role/limit tests; native CI validates the OS
API integration. Ordered native dual-channel connections and the shared OSTC
credit adapter are implemented. Native auxiliary data/control routes are also implemented for Solar Link/Z1.
Automatic native family dispatch remains open. Read-only SCSI/BOT, FAT and standard PTP/MTP backends exist alongside
mounted-file access. Experimental IrDA link and USB dongle adapters need hardware
validation; traits alone do not establish device compatibility.

The generic registry exposes typed parser contexts for model-dependent records,
clock correlation and disputed fields. Browser download routes cover Shearwater,
Pelagic Atom2 including the separate raw VTX GATT carriage, Suunto EON, Halcyon Symbios, Garmin GFDI V0/V1,
DiveSystem/Ratio BLE models, Uwatec Smart BLE models and version-identified Mares
Genius-generation BLE models. Binary-memory Mares devices sharing the same GATT
service select fixed memory framing using their identified version and product.
Quad queries flash size and reconnects before applying its documented fallback. Ratio backups retain the
identified firmware; Uwatec backups retain the device/host clock correlation.
Uwatec bonding is managed by the browser/operating system, and downloaded records
are emitted after the bounded bulk transfer completes. COSMIQ now has a property-discovered browser UART route within its reported Nordic
service, gated by the documented COSMIQ name during automatic selection so unrelated
Nordic UART devices are not probed. Deep Six has a browser route using captured discovery UUIDs and the
length-delimited frame adapter. Simulated GATT tests exercise downloads, identities,
backup restoration and export; the captures establish Deep Six discovery only, and
COSMIQ service confidence remains likely. Oceans S1 now uses the pinned vendor-app
Nordic UART mapping, acknowledged commands and unacknowledged XMODEM controls.
Its bounded LF replies preserve bulk tails across notifications. Browser replay tests
cover downloads, fingerprints, backups, export and cleanup; native BLE also supports
explicit per-write mode selection. The S1 mapping remains likely, without hardware
capture or confirmed download padding. Its reviewed source and simulated replay are
registered separately from the still-missing recorded device evidence.
Other compiled
library sessions must not be presented as browser routes until their concrete
carriages and required metadata are wired and verified.

## Inventory and source boundaries

[protocol-coverage.json](protocol-coverage.json) contains the complete extracted
source observations, source hashes, model codes where provided, transport routes,
source locators, documentation review items, and reviewed implementation evidence.
The extraction retains overlapping observations instead of treating similar names
as proven aliases. Counts below are table entries, not unique physical devices.

| Factual source | Pinned revision | Entries |
| --- | --- | ---: |
| libdivecomputer descriptors | 0194f09d91c8 | 358 |
| Subsurface descriptors | dbf9fc7e512d | 356 |
| Subsurface Garmin product table | dbf9fc7e512d | 18 |
| DiveMate selectable model table | 5.11, local extracted source | 270 |

The inventory has 1,002 source observations and 1,218 model/transport obligations.
Some descriptors advertise several transports. The generic FIT import descriptor
is a file-format entry, not a physical device. The Garmin product table also groups
multiple marketing names under some product IDs. Neither number is a device count.

The two descriptor inventories have 44 family tags each and 45 in their union.
Subsurface adds Garmin and comments out the three Pelagic i330R/DSX descriptors.
Commented descriptors are excluded. The separate Garmin macro table contributes 18
product entries and is expanded explicitly. A descriptor-only regular expression
would miss those entries. DiveMate adds the XDeep/Genz storage and Tusa/Scubapro Z1
protocol groups. These produce 47 source family categories before grouping related
protocols into specification pages. The Mares object protocol is a separate page
although its models share the upstream Icon HD family tag.

There are 39 specification protocol groups. Only first-column family-index table
entries count. `pelagic-common`, `hw-ostc-log-format` and
`shearwater-log-format` are supplements and never count as families. A page can cover
multiple upstream families. The machine inventory retains these distinctions,
including Solution/Eon, D9/Vyper 2, Aladin/Memomouse, OSTC/Frog, the three Sensus
variants, the three older Mares families, and Predator/Petrel.

The old comparison notes report 262 DiveMate model entries. The primary local model
table has 270. The old comparison script skips every line starting with `D`, which
also drops seven DiveSystem models and Divesoft Freedom. The generated registry
contains all 270, but splitting on runs of spaces misses the long
`Puck Pro Plus [Bluelink Pro]` label. This audit uses the primary selectable-model
table, verifies its model/slot/route tuples against the fixed-width registry, and
keeps Aeris as the vendor instead of the registry's unresolved `None` label.

These are pinned local references, not a claim about today's remote repository
HEADs, every firmware release, or models discovered only at runtime. Driver slots
without selectable model entries are tracked as unknowns below. Source labels,
model codes and transport facts are used as data only. The audit contains no copied
or translated external protocol implementation.

Public factual references are [libdivecomputer](https://github.com/libdivecomputer/libdivecomputer),
[Subsurface libdc](https://github.com/subsurface/libdc), and the DiveMate 5.11 local
model inventory. Local source paths in the JSON are relative to the reference root,
not runtime dependencies of the Rust library.

## Executable evidence

The Shearwater download API is `Shearwater::connect`, `identify`, `download` and
`close`, generic over core transport traits and a clock. The pure parser is
`shearwater::parse(&[u8]) -> Result<Dive>`. It handles block and native log encodings.
`BleStream` adapts the Shearwater BLE packets to a byte stream.
`WebBluetoothLink` is a concrete browser GATT backend. Those paths exist in source;
the original baseline audit did not compile Rust; integration subsequently exercises synthetic tests.

Predator downloads now upload the uncompressed 0x20080-byte memory and extract
complete dives from the circular log. `Shearwater::connect_predator` identifies legacy
devices from the cached dump without requiring Petrel data-item commands. Synthetic
tests exercise wrapping, incremental fingerprints, cancellation and overwritten data.
The serial byte order follows the existing block parser and remains unconfirmed on
hardware. A direct Linux/Windows RFCOMM backend now composes with the byte-stream session;
captured Predator replay is still absent. Petrel-family
session tests simulate a Perdix 2 identity, generate dive bytes, and exercise byte
stream and BLE framing variants. They are simulations, not recorded device replays.
They do not attest every recognized model or firmware. A simulated RFCOMM-shaped
byte stream does not establish a concrete native Bluetooth backend.

Each reviewed evidence record pins the whole Rust file with SHA-256 and names the
functions reviewed. Source changes invalidate that record until someone reviews the
new file. The checker rejects missing paths, evidence outside Rust source/tests,
wrong-stage references, placeholder macros, empty functions, and simple constant
error or empty-success stubs. It also checks model/route attestations separately.
Function checks are conservative text checks. The source review and its hash are an
explicit attestation, not static proof that arbitrary Rust code is correct.

A complete claim needs every download, parser, concrete transport and replay path,
plus evidence for every source-advertised model/transport route. A replay counted as
complete needs a recorded-session fixture and provenance file. A synthetic session
cannot satisfy that requirement. Documentation, Cargo features, recognized model
enums, UUID filters, and newly created module names are insufficient. Integrators
must also check feature/module registration and run the appropriate Rust checks;
this Python audit does not replace those checks.

## Coverage by protocol group

Entries count observations across all four source tables and intentionally include
overlap. Every group now has a registered partial implementation and synthetic
tests. The evidence column tracks the separate formal review requirements; it
does not imply hardware validation or complete model/transport support. See the
JSON implementation paths and each module README for current limitations.

| Specification group | Source entries | Implementation status | Formal completeness evidence |
| --- | ---: | --- | --- |
| [atomics-cobalt](spec/families/atomics-cobalt.md) | 6 | Partial, registered | Complete evidence pending |
| [citizen-aqualand](spec/families/citizen-aqualand.md) | 2 | Partial, registered | Complete evidence pending |
| [cochran-commander](spec/families/cochran-commander.md) | 12 | Partial, registered | Complete evidence pending |
| [cressi-edy](spec/families/cressi-edy.md) | 6 | Partial, registered | Complete evidence pending |
| [cressi-goa](spec/families/cressi-goa.md) | 26 | Partial, registered | Complete evidence pending |
| [cressi-leonardo](spec/families/cressi-leonardo.md) | 12 | Partial, registered | Complete evidence pending |
| [deepblu-cosmiq](spec/families/deepblu-cosmiq.md) | 2 | Partial, registered | Complete evidence pending |
| [deepsix-excursion](spec/families/deepsix-excursion.md) | 8 | Partial, registered | Complete evidence pending |
| [diverite-nitekq](spec/families/diverite-nitekq.md) | 2 | Partial, registered | Complete evidence pending |
| [divesoft-freedom](spec/families/divesoft-freedom.md) | 5 | Partial, registered | Complete evidence pending |
| [divesystem-idive](spec/families/divesystem-idive.md) | 166 | Partial, registered | Complete evidence pending |
| [garmin-descent](spec/families/garmin-descent.md) | 27 | Partial, registered | Complete evidence pending |
| [halcyon-symbios](spec/families/halcyon-symbios.md) | 4 | Partial, registered | Complete evidence pending |
| [hw-ostc-legacy](spec/families/hw-ostc-legacy.md) | 12 | Partial, registered | Complete evidence pending |
| [hw-ostc3](spec/families/hw-ostc3.md) | 25 | Partial, registered | Complete evidence pending |
| [liquivision-lynx](spec/families/liquivision-lynx.md) | 12 | Partial, registered | Complete evidence pending |
| [mares-genius](spec/families/mares-genius.md) | 27 | Partial, registered | Complete evidence pending |
| [mares-iconhd](spec/families/mares-iconhd.md) | 44 | Partial, registered | Complete evidence pending |
| [mares-nemo-puck-darwin](spec/families/mares-nemo-puck-darwin.md) | 38 | Partial, registered | Complete evidence pending |
| [mclean-extreme](spec/families/mclean-extreme.md) | 2 | Partial, registered | Complete evidence pending |
| [oceans-s1](spec/families/oceans-s1.md) | 2 | Partial, registered | Complete evidence pending |
| [pelagic-atom2](spec/families/pelagic-atom2.md) | 215 | Partial, registered | Complete evidence pending |
| [pelagic-i330r](spec/families/pelagic-i330r.md) | 5 | Partial, registered | Complete evidence pending |
| [pelagic-veo250](spec/families/pelagic-veo250.md) | 23 | Partial, registered | Complete evidence pending |
| [pelagic-vtpro](spec/families/pelagic-vtpro.md) | 24 | Partial, registered | Complete evidence pending |
| [reefnet-sensus](spec/families/reefnet-sensus.md) | 7 | Partial, registered | Complete evidence pending |
| [seac-screen](spec/families/seac-screen.md) | 6 | Partial, registered | Complete evidence pending |
| [shearwater](spec/families/shearwater.md) | 41 | Partial; Predator memory download implemented | Petrel path / block + native / browser BLE / simulated only |
| [sporasub-sp2](spec/families/sporasub-sp2.md) | 2 | Partial, registered | Complete evidence pending |
| [suunto-d9](spec/families/suunto-d9.md) | 49 | Partial, registered | Complete evidence pending |
| [suunto-eonsteel](spec/families/suunto-eonsteel.md) | 15 | Partial, registered | Complete evidence pending |
| [suunto-solution-eon](spec/families/suunto-solution-eon.md) | 8 | Partial, registered | Complete evidence pending |
| [suunto-vyper](spec/families/suunto-vyper.md) | 26 | Partial, registered | Complete evidence pending |
| [tecdiving-divecomputereu](spec/families/tecdiving-divecomputereu.md) | 2 | Partial, registered | Complete evidence pending |
| [tusa-dc-solar-link](spec/families/tusa-dc-solar-link.md) | 2 | Partial, registered | Complete evidence pending |
| [uwatec-aladin-memomouse](spec/families/uwatec-aladin-memomouse.md) | 16 | Partial, registered | Complete evidence pending |
| [uwatec-smart](spec/families/uwatec-smart.md) | 108 | Partial, registered | Complete evidence pending |
| [xdeep-black](spec/families/xdeep-black.md) | 5 | Partial, registered | Complete evidence pending |
| [zeagle-n2ition3](spec/families/zeagle-n2ition3.md) | 8 | Partial, registered | Complete evidence pending |

All source observations map to a specification group, but that does not establish
complete documentation of each device variant. The JSON lists 314 observations
whose exact case-insensitive model label does not occur in the page's Devices
section. Many are grouped names or aliases. These are review candidates, not 314
proven missing devices. No literal-name match contributes to implementation support.
In particular, review Garmin's regional, G2, X50i, fēnix/tactix/quatix combinations,
OEM Pelagic naming, and Ratio variant names against their actual IDs and layouts.

## Prioritized backlog

1. **P0: establish device evidence.** All 39 groups have registered source and
   synthetic tests. Add captured-session replay fixtures with device, firmware,
   transport provenance and expected parser output. Review each model/route before
   attesting support. Keep Shearwater partial until Predator and Petrel routes have captured
   session evidence and reviewed model coverage.
2. **P0: provide the concrete transport routes.** Browser BLE is implemented for
   selected families. Library backends now cover OS serial including exposed SPP ports,
   HID, raw USB, BLE UART, FTDI/CP210x/Legacy-HX-HXN PL2303/CDC adapters and read-only
   mounted files, SCSI/BOT, FAT and standard PTP/MTP. Experimental IrDA link and
   dongle paths also exist. Remaining work includes
   automatic device/interface dispatch and hardware validation. OS-exposed
   SPP and the direct Linux/Windows RFCOMM backend are separate paths. Verify timeouts, cancellation,
   disconnects and partial reads on actual devices.
3. **P1: finish model-specific behavior in shared groups.** Pelagic Atom2,
   DiveSystem/Ratio, Uwatec Smart, Suunto and Mares have partial implementations.
   Cover remaining firmware layouts, freedive data, gas/tank/event records and
   distinct framing/authentication variants against their specifications. Keep
   the Mares object and binary-memory downloads distinct. Module READMEs identify
   unresolved field semantics and unsupported variants.
4. **P1: complete the less common routes.** Garmin has FIT parsing, mounted-file
   protocol support and a GFDI BLE implementation; authenticated and
   compressed GFDI variants remain incomplete. Multi-link and reliable multi-link
   carriages now include registration, bounded retransmission, receive ordering
   and scoped close; browser routing selects their documented characteristic pairs. Device-settings clock arrays now
   supply a lower-priority zone using the explicit active slot.
   FIT pod mappings, local timestamp correlations and CCR setpoint alerts are
   implemented. Explicit indexed apnea laps expand into separate recordings in
   the parser, browser, backup import and open-format export; unindexed activities
   remain aggregated. Divesoft has BLE, DLF and file downloads, including tank geometry,
   transmitter pressure mapping and the documented firmware gas-ID repair. XDeep/Genz storage and Tusa/Z1 BLE require explicit policies
   for disputed layouts. Add actual device captures before claiming these routes
   work with the source-advertised models.
5. **P1: harden every parser and decoder.** Add fuzz targets and parser snapshots,
   exercise resource limits and malformed-input paths, and integrate the remaining
   application dispatch routes. Registered modules and synthetic fixtures remain
   partial until concrete transports and reviewed model/route evidence exist.
6. **P1: resolve inventory and documentation unknowns.** Review the 314 literal-name
   candidates and aliases without assuming spelling similarity proves wire
   compatibility. Confirm the exact model IDs for Aladin Tec 3H and Subgear XP-H /
   XP-3H. Refresh local source pins deliberately before claiming parity with a newer
   upstream version. Recompute inventories and review newly introduced models.
7. **P2: investigate nonselectable discovery slots.** Slots 7, 15, 30, 32, 53, 58,
   72, 73-78, 81 and 83 have constructed drivers without selectable model rows.
   Their discovery strings include Spartan and Crest-GA, which are not model
   support claims. Slot 84 has a Voltcraft discovery name and notes infer an energy
   meter; exclude it from dive family counts until product identity is established.
   Determine whether third-party cable mode switching belongs in the transport
   compatibility goal, without inventing an additional dive protocol family.

## Running the checker

From the repository root, the strict command is:

```sh
python3 -I scripts/check-protocol-coverage.py
```

It returns 1 for known parity gaps and 2 for invalid inventory/evidence. The baseline
has 155 unmet checks across 39 groups. Multiple checks can describe the same missing
implementation; 155 is not a count of independent protocols or bugs.

To check inventory consistency while allowing the explicitly documented gaps:

```sh
python3 -I scripts/check-protocol-coverage.py --audit
python3 -I scripts/check-protocol-coverage.py --audit \
  --reference-root /home/vibepod/workspaces/divemate-apk
```

The second command re-extracts the primary inventories, verifies source hashes, and
cross-checks the secondary DiveMate registry when it is available. This permits an
offline audit and does not execute external implementation code. An audit-mode pass
only establishes consistency of the pinned inventory and reviewed evidence.
