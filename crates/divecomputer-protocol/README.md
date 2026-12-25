# divecomputer-protocol

Dive computer download protocols, part of
[divecomputer-rs](https://github.com/michidk/divecomputer-rs). Each protocol family is a
module behind a Cargo feature of the same name, implemented from the
[Dive Computer Protocols](https://michidk.github.io/divecomputer-rs/) specification.

Applications should use the [`divecomputer` facade](https://github.com/michidk/divecomputer-rs/tree/main/crates/divecomputer), which
exposes these APIs under `protocol` and forwards the family feature flags.

Protocols are `async` and generic over the transport traits in `divecomputer-core`, so
callers can provide native or browser adapters. The crate is `no_std` and has no
runtime dependency. A protocol adapter does not supply an OS transport backend.

| Feature | Implementation status |
| --- | --- |
| `atomics-cobalt` | [Source and limitations](src/atomics_cobalt/README.md), partial family support with synthetic tests |
| `citizen-aqualand` | [Source and limitations](src/citizen_aqualand/README.md), partial family support with synthetic tests |
| `cochran-commander` | [Source and limitations](src/cochran_commander/README.md), partial family support with synthetic tests |
| `cressi-edy` | [Source and limitations](src/cressi_edy/README.md), partial family support with synthetic tests |
| `cressi-goa` | [Source and limitations](src/cressi_goa/README.md), partial family support with synthetic tests |
| `cressi-leonardo` | [Source and limitations](src/cressi_leonardo/README.md), partial family support with synthetic tests |
| `deepblu-cosmiq` | [Source and limitations](src/deepblu_cosmiq/README.md), partial family support with synthetic tests |
| `deepsix-excursion` | [Source and limitations](src/deepsix_excursion/README.md), partial family support with synthetic tests |
| `diverite-nitekq` | [Source and limitations](src/diverite_nitekq/README.md), partial family support with synthetic tests |
| `divesoft-freedom` | [Source and limitations](src/divesoft_freedom/README.md), partial family support with synthetic tests |
| `divesystem-idive` | [Source and limitations](src/divesystem_idive/README.md), partial family support with synthetic tests |
| `garmin-descent` | [Source and limitations](src/garmin_descent/README.md), partial family support with synthetic tests |
| `halcyon-symbios` | [Source and limitations](src/halcyon_symbios/README.md), partial family support with synthetic tests |
| `hw-ostc-legacy` | [Source and limitations](src/hw_ostc_legacy/README.md), partial family support with synthetic tests |
| `hw-ostc3` | [Source and limitations](src/hw_ostc3/README.md), partial family support with synthetic tests |
| `liquivision-lynx` | [Source and limitations](src/liquivision_lynx/README.md), partial family support with synthetic tests |
| `mares-genius` | [Source and limitations](src/mares_genius/README.md), partial family support with synthetic tests |
| `mares-iconhd` | [Source and limitations](src/mares_iconhd/README.md), partial family support with synthetic tests |
| `mares-nemo-puck-darwin` | [Source and limitations](src/mares_nemo_puck_darwin/README.md), partial family support with synthetic tests |
| `mclean-extreme` | [Source and limitations](src/mclean_extreme/README.md), partial family support with synthetic tests |
| `oceans-s1` | [Source and limitations](src/oceans_s1/README.md), partial family support with synthetic tests |
| `pelagic-atom2` | [Source and limitations](src/pelagic_atom2/README.md), partial family support with synthetic tests |
| `pelagic-i330r` | [Source and limitations](src/pelagic_i330r/README.md), partial family support with synthetic tests |
| `pelagic-veo250` | [Source and limitations](src/pelagic_veo250/README.md), partial family support with synthetic tests |
| `pelagic-vtpro` | [Source and limitations](src/pelagic_vtpro/README.md), partial family support with synthetic tests |
| `reefnet-sensus` | [Source and limitations](src/reefnet_sensus/README.md), partial family support with synthetic tests |
| `seac-screen` | [Source and limitations](src/seac_screen/README.md), partial family support with synthetic tests |
| `shearwater` | [Source](src/shearwater/mod.rs), partial family support with synthetic tests |
| `sporasub-sp2` | [Source and limitations](src/sporasub_sp2/README.md), partial family support with synthetic tests |
| `suunto-d9` | [Source and limitations](src/suunto_d9/README.md), partial family support with synthetic tests |
| `suunto-eonsteel` | [Source and limitations](src/suunto_eonsteel/README.md), partial family support with synthetic tests |
| `suunto-solution-eon` | [Source and limitations](src/suunto_solution_eon/README.md), partial family support with synthetic tests |
| `suunto-vyper` | [Source and limitations](src/suunto_vyper/README.md), partial family support with synthetic tests |
| `tecdiving-divecomputereu` | [Source and limitations](src/tecdiving_divecomputereu/README.md), partial family support with synthetic tests |
| `tusa-dc-solar-link` | [Source and limitations](src/tusa_dc_solar_link/README.md), partial family support with synthetic tests |
| `uwatec-aladin-memomouse` | [Source and limitations](src/uwatec_aladin_memomouse/README.md), partial family support with synthetic tests |
| `uwatec-smart` | [Source and limitations](src/uwatec_smart/README.md), partial family support with synthetic tests |
| `xdeep-black` | [Source and limitations](src/xdeep_black/README.md), partial family support with synthetic tests |
| `zeagle-n2ition3` | [Source and limitations](src/zeagle_n2ition3/README.md), partial family support with synthetic tests |

Only `shearwater` is enabled by default. These entries describe source APIs, not
complete model or hardware coverage. See each module's README for unresolved
fields and fixture provenance, and the [coverage audit](../../docs/protocol-coverage.md)
for the remaining parity requirements. New family fixtures are synthetic rather
than captured device sessions.

The `registry::Family` identifiers cover enabled families. `registry::Parser` carries
explicit identity, model, clock and ambiguous-layout context for generic parsing.
The simple `Family::parse` helper accepts self-describing formats and reports missing
context for the others. BLE profile entries describe executable browser carriages.

Parsing is separate from downloading and needs no device: `shearwater::parse(raw.data())`
turns a downloaded dive into a `divecomputer_core::dive::Dive`.

Licensed under either of Apache License, Version 2.0 or MIT license at your option.
