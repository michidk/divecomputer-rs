//! Model data derived from the factual tables in pelagic-common.md.
use divecomputer_core::{Error, Result};

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub memory_end: u32,
    pub high_base: u32,
    pub log_begin: u32,
    pub log_end: u32,
    pub entry_size: usize,
    pub profile_begin: u32,
    pub profile_end: u32,
    pub exclusive_log_end: bool,
    pub pointers: u8,
    pub block: usize,
}

const MEMPTY: Layout = Layout {
    memory_end: 0x400,
    high_base: 0,
    log_begin: 0,
    log_end: 0,
    entry_size: 8,
    profile_begin: 0,
    profile_end: 0,
    exclusive_log_end: false,
    pointers: 0,
    block: 16,
};
const M32A: Layout = Layout {
    memory_end: 0x8000,
    high_base: 0,
    log_begin: 0x0240,
    log_end: 0x0440,
    entry_size: 8,
    profile_begin: 0x0440,
    profile_end: 0x8000,
    exclusive_log_end: false,
    pointers: 0,
    block: 16,
};
const M64D: Layout = Layout {
    memory_end: 0x10000,
    high_base: 0,
    log_begin: 0x0240,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0x10000,
    exclusive_log_end: false,
    pointers: 0,
    block: 16,
};
const M64A: Layout = Layout {
    memory_end: 0xFFF0,
    high_base: 0,
    log_begin: 0x0240,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0xFE00,
    exclusive_log_end: false,
    pointers: 0,
    block: 16,
};
const M64B: Layout = Layout {
    memory_end: 0x10000,
    high_base: 0,
    log_begin: 0x0240,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0xFE00,
    exclusive_log_end: false,
    pointers: 0,
    block: 16,
};
const M64C: Layout = Layout {
    memory_end: 0xFFF0,
    high_base: 0,
    log_begin: 0x0240,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0xFFF0,
    exclusive_log_end: false,
    pointers: 0,
    block: 16,
};
const M64W: Layout = Layout {
    memory_end: 0xFFF0,
    high_base: 0,
    log_begin: 0x03D0,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0xFE00,
    exclusive_log_end: false,
    pointers: 0,
    block: 16,
};
const M64P: Layout = Layout {
    memory_end: 0x10000,
    high_base: 0,
    log_begin: 0x03E0,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0xFE00,
    exclusive_log_end: false,
    pointers: 0,
    block: 128,
};
const M64Z: Layout = Layout {
    memory_end: 0xFFF0,
    high_base: 0,
    log_begin: 0x0240,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0xFE00,
    exclusive_log_end: false,
    pointers: 1,
    block: 16,
};
const M64R: Layout = Layout {
    memory_end: 0xFFF0,
    high_base: 0,
    log_begin: 0x0400,
    log_end: 0x0600,
    entry_size: 8,
    profile_begin: 0x0600,
    profile_end: 0xFE00,
    exclusive_log_end: true,
    pointers: 1,
    block: 16,
};
const M64F: Layout = Layout {
    memory_end: 0x10000,
    high_base: 0,
    log_begin: 0x0100,
    log_end: 0x0D80,
    entry_size: 32,
    profile_begin: 0x0D80,
    profile_end: 0x10000,
    exclusive_log_end: false,
    pointers: 3,
    block: 16,
};
const M128F: Layout = Layout {
    memory_end: 0x20000,
    high_base: 0,
    log_begin: 0x0100,
    log_end: 0x0D80,
    entry_size: 32,
    profile_begin: 0x0D80,
    profile_end: 0x20000,
    exclusive_log_end: false,
    pointers: 2,
    block: 128,
};
const M128O: Layout = Layout {
    memory_end: 0x20000,
    high_base: 0,
    log_begin: 0x0240,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0x1FE00,
    exclusive_log_end: false,
    pointers: 1,
    block: 16,
};
const M128C: Layout = Layout {
    memory_end: 0x20000,
    high_base: 0,
    log_begin: 0x10C0,
    log_end: 0x1400,
    entry_size: 8,
    profile_begin: 0x1400,
    profile_end: 0x1FE00,
    exclusive_log_end: false,
    pointers: 1,
    block: 16,
};
const M128A: Layout = Layout {
    memory_end: 0x20000,
    high_base: 0,
    log_begin: 0x0400,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0x1FE00,
    exclusive_log_end: false,
    pointers: 1,
    block: 16,
};
const M128V: Layout = Layout {
    memory_end: 0x20000,
    high_base: 0,
    log_begin: 0x0420,
    log_end: 0x0A40,
    entry_size: 8,
    profile_begin: 0x0A40,
    profile_end: 0x1FE00,
    exclusive_log_end: false,
    pointers: 1,
    block: 16,
};
const M256T: Layout = Layout {
    memory_end: 0x40000,
    high_base: 0,
    log_begin: 0x0780,
    log_end: 0x1000,
    entry_size: 8,
    profile_begin: 0x1000,
    profile_end: 0x40000,
    exclusive_log_end: false,
    pointers: 1,
    block: 16,
};
const M256C: Layout = Layout {
    memory_end: 0x40000,
    high_base: 0,
    log_begin: 0x0900,
    log_end: 0x1000,
    entry_size: 16,
    profile_begin: 0x1000,
    profile_end: 0x3FE00,
    exclusive_log_end: false,
    pointers: 1,
    block: 256,
};
const M256Q: Layout = Layout {
    memory_end: 0x40000,
    high_base: 0,
    log_begin: 0x10C0,
    log_end: 0x1400,
    entry_size: 16,
    profile_begin: 0x1400,
    profile_end: 0x3FE00,
    exclusive_log_end: false,
    pointers: 1,
    block: 16,
};
const MHX: Layout = Layout {
    memory_end: 0x0044_0000,
    high_base: 0x40000,
    log_begin: 0x1000,
    log_end: 0x10000,
    entry_size: 16,
    profile_begin: 0x40000,
    profile_end: 0x0044_0000,
    exclusive_log_end: false,
    pointers: 1,
    block: 256,
};
const MHR: Layout = Layout {
    memory_end: 0x0064_0000,
    high_base: 0x40000,
    log_begin: 0x2000,
    log_end: 0x10000,
    entry_size: 16,
    profile_begin: 0x40000,
    profile_end: 0x0064_0000,
    exclusive_log_end: false,
    pointers: 1,
    block: 256,
};

/// A documented Pelagic Atom2 model code (big-endian ASCII letters).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Model(u16);
impl Model {
    /// Aqualung i770R, advertised with the prefix FQ, layout L-HR.
    pub const I770R: Self = Self(0x4651);
    /// A model from the specification's Atom2 table.
    ///
    /// # Errors
    /// Unsupported for a code from another family or an undocumented model.
    pub fn from_code(code: u16) -> Result<Self> {
        if MODELS.iter().any(|entry| entry.code == code) {
            Ok(Self(code))
        } else {
            Err(Error::Unsupported("Pelagic Atom2 model code"))
        }
    }
    /// All documented model codes, in specification order.
    pub fn all() -> impl Iterator<Item = Self> {
        MODELS.iter().map(|entry| Self(entry.code))
    }
    /// The device's numeric code.
    #[must_use]
    pub const fn code(self) -> u16 {
        self.0
    }
    /// Vendor and product name from the model table.
    #[must_use]
    pub fn name(self) -> &'static str {
        self.definition()
            .map_or("Unknown Pelagic Atom2", |entry| entry.name)
    }
    fn definition(self) -> Option<&'static Definition> {
        MODELS.iter().find(|entry| entry.code == self.0)
    }
}
struct Definition {
    code: u16,
    name: &'static str,
    version: &'static [u8],
    minimum: u16,
    layout: Layout,
}
static MODELS: &[Definition] = &[
    Definition {
        code: 0x4342,
        name: "Oceanic Atom 2.0",
        version: b"2M ATOM r\0\0 512K",
        minimum: 0x3349,
        layout: M64A,
    },
    Definition {
        code: 0x4458,
        name: "Sherwood Wisdom 3",
        version: b"WISDOM R\0\0  512K",
        minimum: 0x3342,
        layout: M64W,
    },
    Definition {
        code: 0x4550,
        name: "Beuchat Mundial 3",
        version: b"MUNDIAL R\0\0 512K",
        minimum: 0x3300,
        layout: M64F,
    },
    Definition {
        code: 0x4344,
        name: "Oceanic Geo",
        version: b"OCE GEO R\0\0 512K",
        minimum: 0x3242,
        layout: M64A,
    },
    Definition {
        code: 0x4345,
        name: "Aeris Manta",
        version: b"MANTA  R\0\0  512K",
        minimum: 0x3242,
        layout: M64A,
    },
    Definition {
        code: 0x4250,
        name: "Oceanic Atom 1.0",
        version: b"ATOM rev\0\0  256K",
        minimum: 0x0000,
        layout: M32A,
    },
    Definition {
        code: 0x4257,
        name: "Aeris Epic (first code)",
        version: b"2M EPIC r\0\0 512K",
        minimum: 0x0000,
        layout: M64C,
    },
    Definition {
        code: 0x4258,
        name: "Oceanic VT3",
        version: b"OCE VT3 R\0\0 512K",
        minimum: 0x0000,
        layout: M64D,
    },
    Definition {
        code: 0x4259,
        name: "Aeris Elite T3 (first code)",
        version: b"ELITET3 R\0\0 512K",
        minimum: 0x0000,
        layout: M64D,
    },
    Definition {
        code: 0x4346,
        name: "Aeris XR-1 NX",
        version: b"AERIS XR1 NX R\0\0",
        minimum: 0x0000,
        layout: MEMPTY,
    },
    Definition {
        code: 0x4347,
        name: "Oceanic Datamask",
        version: b"DATAMASK \0\0 512K",
        minimum: 0x0000,
        layout: M64D,
    },
    Definition {
        code: 0x4348,
        name: "Aeris Compumask",
        version: b"COMPMASK \0\0 512K",
        minimum: 0x0000,
        layout: M64D,
    },
    Definition {
        code: 0x434D,
        name: "Aeris F10",
        version: b"FREEWAER \0\0 512K",
        minimum: 0x0000,
        layout: M64F,
    },
    Definition {
        code: 0x434E,
        name: "Oceanic OC1 (first code)",
        version: b"OCWATCH R\0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x4350,
        name: "Sherwood Wisdom 2",
        version: b"WISDOM R\0\0  512K",
        minimum: 0x0000,
        layout: M64W,
    },
    Definition {
        code: 0x4353,
        name: "Sherwood Insight 2",
        version: b"INSIGHT2 \0\0 512K",
        minimum: 0x0000,
        layout: M64A,
    },
    Definition {
        code: 0x4354,
        name: "Genesis React Pro White",
        version: b"REACPRO2 \0\0 512K",
        minimum: 0x0000,
        layout: M64R,
    },
    Definition {
        code: 0x4357,
        name: "Tusa Element II (IQ-750)",
        version: b"ELEMENT2 \0\0 512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x4358,
        name: "Oceanic Veo 1.0",
        version: b"OCEVEO10 \0\0   8K",
        minimum: 0x0000,
        layout: MEMPTY,
    },
    Definition {
        code: 0x4359,
        name: "Oceanic Veo 2.0",
        version: b"OCEVEO20 \0\0 512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x435A,
        name: "Oceanic Veo 3.0",
        version: b"OCEVEO30 \0\0 512K",
        minimum: 0x0000,
        layout: M64A,
    },
    Definition {
        code: 0x4441,
        name: "Tusa Zen (IQ-900)",
        version: b"TUSAZEN \0\0  512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x4442,
        name: "Tusa Zen Air (IQ-950)",
        version: b"TUZENAIR \0\0 512K",
        minimum: 0x0000,
        layout: M64Z,
    },
    Definition {
        code: 0x4443,
        name: "Aeris Atmos AI 2",
        version: b"ATMOSAI R\0\0 512K",
        minimum: 0x0000,
        layout: M64A,
    },
    Definition {
        code: 0x4444,
        name: "Oceanic Pro Plus 2.1",
        version: b"PROPLUS2 \0\0 512K",
        minimum: 0x0000,
        layout: M64A,
    },
    Definition {
        code: 0x4446,
        name: "Oceanic Geo 2.0",
        version: b"OCEGEO20 \0\0 512K",
        minimum: 0x0000,
        layout: M64A,
    },
    Definition {
        code: 0x4447,
        name: "Oceanic VT4",
        version: b"OCEANVT4 \0\0 1024",
        minimum: 0x0000,
        layout: M128V,
    },
    Definition {
        code: 0x4449,
        name: "Oceanic OC1 (second code)",
        version: b"OC1WATCH \0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x444B,
        name: "Beuchat Voyager 2G",
        version: b"VOYAGE2G \0\0 512K",
        minimum: 0x0000,
        layout: M64Z,
    },
    Definition {
        code: 0x444C,
        name: "Oceanic Atom 3.0",
        version: b"OCEATOM3 \0\0 1024",
        minimum: 0x0000,
        layout: M128A,
    },
    Definition {
        code: 0x444D,
        name: "Hollis DG03",
        version: b"HOLLDG03 \0\0 512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x4450,
        name: "Oceanic OCS",
        version: b"OCSWATCH \0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x4452,
        name: "Oceanic VT 4.1",
        version: b"OCEAVT41 \0\0 1024",
        minimum: 0x0000,
        layout: M128V,
    },
    Definition {
        code: 0x4453,
        name: "Aeris Epic (second code)",
        version: b"EPIC1  R\0\0  512K",
        minimum: 0x0000,
        layout: M64C,
    },
    Definition {
        code: 0x4455,
        name: "Aeris Elite T3 (second code)",
        version: b"ELITET31 \0\0 512K",
        minimum: 0x0000,
        layout: M64D,
    },
    Definition {
        code: 0x4456,
        name: "Oceanic Atom 3.1",
        version: b"ATOM31  \0\0  1024",
        minimum: 0x0000,
        layout: M128A,
    },
    Definition {
        code: 0x4457,
        name: "Aeris A300 AI",
        version: b"AERISAIR \0\0 1024",
        minimum: 0x0000,
        layout: M128V,
    },
    Definition {
        code: 0x445A,
        name: "Aeris A300",
        version: b"AERIA300 \0\0 512K",
        minimum: 0x0000,
        layout: M64C,
    },
    Definition {
        code: 0x4542,
        name: "Hollis TX1",
        version: b"HOLLDG04 \0\0 2048",
        minimum: 0x0000,
        layout: M256T,
    },
    Definition {
        code: 0x4543,
        name: "Beuchat Mundial 2",
        version: b"MUNDIAL R\0\0 512K",
        minimum: 0x0000,
        layout: M64F,
    },
    Definition {
        code: 0x4545,
        name: "Sherwood Amphos",
        version: b"AMPHOSSW \0\0 512K",
        minimum: 0x0000,
        layout: M64Z,
    },
    Definition {
        code: 0x4546,
        name: "Sherwood Amphos Air",
        version: b"AMPHOAIR \0\0 512K",
        minimum: 0x0000,
        layout: M64Z,
    },
    Definition {
        code: 0x4548,
        name: "Oceanic Pro Plus 3",
        version: b"PROPLUS3 \0\0 512K",
        minimum: 0x0000,
        layout: M64P,
    },
    Definition {
        code: 0x4549,
        name: "Aeris F11",
        version: b"AERISF11 \0\0 1024",
        minimum: 0x0000,
        layout: M128F,
    },
    Definition {
        code: 0x454B,
        name: "Oceanic OCi",
        version: b"OCEANOCI \0\0 1024",
        minimum: 0x0000,
        layout: M128C,
    },
    Definition {
        code: 0x454C,
        name: "Aeris A300CS",
        version: b"AER300CS \0\0 2048",
        minimum: 0x0000,
        layout: M256C,
    },
    Definition {
        code: 0x454E,
        name: "Tusa Talis",
        version: b"TUSTALIS \0\0 512K",
        minimum: 0x0000,
        layout: M64Z,
    },
    Definition {
        code: 0x4552,
        name: "Oceanic Pro Plus X",
        version: b"OCEANOCX \0\0 \0\0\0\0",
        minimum: 0x0000,
        layout: MHX,
    },
    Definition {
        code: 0x4553,
        name: "Oceanic F10",
        version: b"OCEANF10 \0\0 512K",
        minimum: 0x0000,
        layout: M64F,
    },
    Definition {
        code: 0x4554,
        name: "Oceanic F11",
        version: b"OCEANF11 \0\0 1024",
        minimum: 0x0000,
        layout: M128F,
    },
    Definition {
        code: 0x4555,
        name: "Subgear XP-Air",
        version: b"XPSUBAIR \0\0 1024",
        minimum: 0x0000,
        layout: M128V,
    },
    Definition {
        code: 0x4556,
        name: "Sherwood Vision",
        version: b"SWVISION \0\0 1024",
        minimum: 0x0000,
        layout: M128V,
    },
    Definition {
        code: 0x4557,
        name: "Oceanic VTX",
        version: b"OCEANVTX \0\0 2048",
        minimum: 0x0000,
        layout: M256C,
    },
    Definition {
        code: 0x4559,
        name: "Aqualung i300",
        version: b"AQUAI300 \0\0 512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x455A,
        name: "Aqualung i750TC",
        version: b"AQUAI750 \0\0 2048",
        minimum: 0x0000,
        layout: M256C,
    },
    Definition {
        code: 0x4641,
        name: "Aqualung i450T",
        version: b"AQUAI450 \0\0 2048",
        minimum: 0x0000,
        layout: M256Q,
    },
    Definition {
        code: 0x4642,
        name: "Aqualung i550",
        version: b"AQUAI550 \0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x4646,
        name: "Aqualung i200",
        version: b"AQUAI200 \0\0 512K",
        minimum: 0x0000,
        layout: M64A,
    },
    Definition {
        code: 0x4647,
        name: "Sherwood Sage",
        version: b"SWDRAGON \0\0 2048",
        minimum: 0x0000,
        layout: M256C,
    },
    Definition {
        code: 0x4648,
        name: "Aqualung i300C",
        version: b"AQUA300C \0\0 512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x4649,
        name: "Aqualung i200C (first code)",
        version: b"AQUA200C \0\0 512K",
        minimum: 0x0000,
        layout: M64A,
    },
    Definition {
        code: 0x464E,
        name: "Aqualung i100 (first code)",
        version: b"AQUAI100 \0\0 512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x4651,
        name: "Aqualung i770R",
        version: b"AQUA770R \0\0 \0\0\0\0",
        minimum: 0x0000,
        layout: MHR,
    },
    Definition {
        code: 0x4652,
        name: "Aqualung i550C",
        version: b"AQUA550C \0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x4653,
        name: "Oceanic Geo 4.0",
        version: b"OCEGEO40 \0\0 512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x4654,
        name: "Oceanic Veo 4.0",
        version: b"VEOSMART \0\0 512K",
        minimum: 0x0000,
        layout: M64B,
    },
    Definition {
        code: 0x4655,
        name: "Sherwood Wisdom 4",
        version: b"WISDOM04 \0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x4656,
        name: "Oceanic Pro Plus 4",
        version: b"PROPLUS4 \0\0 512K",
        minimum: 0x0000,
        layout: M64P,
    },
    Definition {
        code: 0x4657,
        name: "Sherwood Amphos 2.0",
        version: b"AMPHOS20 \0\0 512K",
        minimum: 0x0000,
        layout: M64Z,
    },
    Definition {
        code: 0x4658,
        name: "Sherwood Amphos Air 2.0",
        version: b"AMPAIR20 \0\0 512K",
        minimum: 0x0000,
        layout: M64Z,
    },
    Definition {
        code: 0x4742,
        name: "Sherwood Beacon",
        version: b"SWBEACON \0\0 2048",
        minimum: 0x0000,
        layout: M256C,
    },
    Definition {
        code: 0x4743,
        name: "Aqualung i470TC",
        version: b"AQUA470C \0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x4745,
        name: "Aqualung i100 (second code)",
        version: b"AQUAI100 \0\0 1024",
        minimum: 0x0000,
        layout: M128V,
    },
    Definition {
        code: 0x4749,
        name: "Aqualung i200C (second code)",
        version: b"AQUA200C \0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x474B,
        name: "Oceanic Geo Air",
        version: b"GEOAIR   \0\0 1024",
        minimum: 0x0000,
        layout: M128O,
    },
    Definition {
        code: 0x4342,
        name: "Oceanic Atom 2.0",
        version: b"2M ATOM r\0\0 512K",
        minimum: 0,
        layout: M64C,
    },
    Definition {
        code: 0x4344,
        name: "Oceanic Geo",
        version: b"OCE GEO R\0\0 512K",
        minimum: 0,
        layout: M64C,
    },
    Definition {
        code: 0x4345,
        name: "Aeris Manta",
        version: b"MANTA  R\0\0  512K",
        minimum: 0,
        layout: M64C,
    },
    Definition {
        code: 0x4451,
        name: "Oceanic OC1",
        version: b"",
        minimum: 0,
        layout: M128O,
    },
];
pub(super) fn match_version(version: &[u8]) -> Result<(Model, Layout)> {
    for entry in MODELS {
        if version.len() != 16
            || entry.version.len() != 16
            || !entry
                .version
                .iter()
                .zip(version)
                .all(|(&pattern, &byte)| pattern == 0 || pattern == byte)
        {
            continue;
        }
        let firmware = entry
            .version
            .iter()
            .zip(version)
            .skip_while(|(pattern, _)| **pattern != 0)
            .take_while(|(pattern, _)| **pattern == 0)
            .fold(0u16, |value, (_, &byte)| {
                value.wrapping_shl(8) | u16::from(byte)
            });
        if firmware < entry.minimum {
            continue;
        }
        return Ok((Model(entry.code), entry.layout));
    }
    Err(Error::Unsupported("unrecognized Pelagic Atom2 version"))
}
