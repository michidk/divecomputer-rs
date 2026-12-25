# Protocol families

Dive computer download protocols, part of
[divecomputer-rs](https://github.com/michidk/divecomputer-rs). Each protocol family is a
module behind a Cargo feature of the same name, implemented from the
[Dive Computer Protocols](https://michidk.github.io/divecomputer-rs/) specification.

Protocols are `async` and generic over the transport traits in `divecomputer::transport`, so
callers can provide native or browser adapters. These modules are `no_std` and has no
runtime dependency. A protocol adapter does not supply an OS transport backend.

| Feature | Implementation status |
| --- | --- |
| `atomics-cobalt` | [Source and limitations](atomics_cobalt/README.md), partial family support with synthetic tests |
| `citizen-aqualand` | [Source and limitations](citizen_aqualand/README.md), partial family support with synthetic tests |
| `cochran-commander` | [Source and limitations](cochran_commander/README.md), partial family support with synthetic tests |
| `cressi-edy` | [Source and limitations](cressi_edy/README.md), partial family support with synthetic tests |
| `cressi-goa` | [Source and limitations](cressi_goa/README.md), partial family support with synthetic tests |
| `cressi-leonardo` | [Source and limitations](cressi_leonardo/README.md), partial family support with synthetic tests |
| `deepblu-cosmiq` | [Source and limitations](deepblu_cosmiq/README.md), partial family support with synthetic tests |
| `deepsix-excursion` | [Source and limitations](deepsix_excursion/README.md), partial family support with synthetic tests |
| `diverite-nitekq` | [Source and limitations](diverite_nitekq/README.md), partial family support with synthetic tests |
| `divesoft-freedom` | [Source and limitations](divesoft_freedom/README.md), partial family support with synthetic tests |
| `divesystem-idive` | [Source and limitations](divesystem_idive/README.md), partial family support with synthetic tests |
| `garmin-descent` | [Source and limitations](garmin_descent/README.md), partial family support with synthetic tests |
| `halcyon-symbios` | [Source and limitations](halcyon_symbios/README.md), partial family support with synthetic tests |
| `hw-ostc-legacy` | [Source and limitations](hw_ostc_legacy/README.md), partial family support with synthetic tests |
| `hw-ostc3` | [Source and limitations](hw_ostc3/README.md), partial family support with synthetic tests |
| `liquivision-lynx` | [Source and limitations](liquivision_lynx/README.md), partial family support with synthetic tests |
| `mares-genius` | [Source and limitations](mares_genius/README.md), partial family support with synthetic tests |
| `mares-iconhd` | [Source and limitations](mares_iconhd/README.md), partial family support with synthetic tests |
| `mares-nemo-puck-darwin` | [Source and limitations](mares_nemo_puck_darwin/README.md), partial family support with synthetic tests |
| `mclean-extreme` | [Source and limitations](mclean_extreme/README.md), partial family support with synthetic tests |
| `oceans-s1` | [Source and limitations](oceans_s1/README.md), partial family support with synthetic tests |
| `pelagic-atom2` | [Source and limitations](pelagic_atom2/README.md), partial family support with synthetic tests |
| `pelagic-i330r` | [Source and limitations](pelagic_i330r/README.md), partial family support with synthetic tests |
| `pelagic-veo250` | [Source and limitations](pelagic_veo250/README.md), partial family support with synthetic tests |
| `pelagic-vtpro` | [Source and limitations](pelagic_vtpro/README.md), partial family support with synthetic tests |
| `reefnet-sensus` | [Source and limitations](reefnet_sensus/README.md), partial family support with synthetic tests |
| `seac-screen` | [Source and limitations](seac_screen/README.md), partial family support with synthetic tests |
| `shearwater` | [Source](shearwater/mod.rs), partial family support with synthetic tests |
| `sporasub-sp2` | [Source and limitations](sporasub_sp2/README.md), partial family support with synthetic tests |
| `suunto-d9` | [Source and limitations](suunto_d9/README.md), partial family support with synthetic tests |
| `suunto-eonsteel` | [Source and limitations](suunto_eonsteel/README.md), partial family support with synthetic tests |
| `suunto-solution-eon` | [Source and limitations](suunto_solution_eon/README.md), partial family support with synthetic tests |
| `suunto-vyper` | [Source and limitations](suunto_vyper/README.md), partial family support with synthetic tests |
| `tecdiving-divecomputereu` | [Source and limitations](tecdiving_divecomputereu/README.md), partial family support with synthetic tests |
| `tusa-dc-solar-link` | [Source and limitations](tusa_dc_solar_link/README.md), partial family support with synthetic tests |
| `uwatec-aladin-memomouse` | [Source and limitations](uwatec_aladin_memomouse/README.md), partial family support with synthetic tests |
| `uwatec-smart` | [Source and limitations](uwatec_smart/README.md), partial family support with synthetic tests |
| `xdeep-black` | [Source and limitations](xdeep_black/README.md), partial family support with synthetic tests |
| `zeagle-n2ition3` | [Source and limitations](zeagle_n2ition3/README.md), partial family support with synthetic tests |

Only `shearwater` is enabled by default. These entries describe source APIs, not
complete model or hardware coverage. See each module's README for unresolved
fields and fixture provenance, and the [coverage audit](../../../../docs/protocol-coverage.md)
for the remaining parity requirements. New family fixtures are synthetic rather
than captured device sessions.

The `registry::Family` identifiers cover enabled families. `registry::Parser` carries
explicit identity, model, clock and ambiguous-layout context for generic parsing.
The simple `Family::parse` helper accepts self-describing formats and reports missing
context for the others. BLE profile entries describe executable browser carriages.

Parsing is separate from downloading and needs no device: `shearwater::parse(raw.data())`
turns a downloaded dive into a `divecomputer::dive::Dive`.

Licensed under either of Apache License, Version 2.0 or MIT license at your option.
