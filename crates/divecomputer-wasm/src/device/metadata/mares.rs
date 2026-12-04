//! Explicit Mares layouts retained when the wire cannot identify the product.
use divecomputer_protocol::{mares_iconhd as memory, mares_nemo_puck_darwin as legacy};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum MemoryModel {
    IconHd,
    IconHdNet,
    Matrix,
    Puck,
    Quad,
    QuadLarge,
    QuadAir,
    Smart,
    SmartAir,
    SmartApnea,
}
impl MemoryModel {
    pub(crate) fn from_protocol(model: memory::Model) -> divecomputer_core::Result<Self> {
        Ok(match model {
            memory::Model::IconHd => Self::IconHd,
            memory::Model::IconHdNet => Self::IconHdNet,
            memory::Model::Matrix => Self::Matrix,
            memory::Model::Puck => Self::Puck,
            memory::Model::Quad => Self::Quad,
            memory::Model::QuadLarge => Self::QuadLarge,
            memory::Model::QuadAir => Self::QuadAir,
            memory::Model::Smart => Self::Smart,
            memory::Model::SmartAir => Self::SmartAir,
            memory::Model::SmartApnea => Self::SmartApnea,
            _ => return Err(divecomputer_core::Error::Unsupported("Mares memory model")),
        })
    }
    pub(crate) const fn protocol(self) -> memory::Model {
        match self {
            Self::IconHd => memory::Model::IconHd,
            Self::IconHdNet => memory::Model::IconHdNet,
            Self::Matrix => memory::Model::Matrix,
            Self::Puck => memory::Model::Puck,
            Self::Quad => memory::Model::Quad,
            Self::QuadLarge => memory::Model::QuadLarge,
            Self::QuadAir => memory::Model::QuadAir,
            Self::Smart => memory::Model::Smart,
            Self::SmartAir => memory::Model::SmartAir,
            Self::SmartApnea => memory::Model::SmartApnea,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum LegacyVariant {
    Nemo,
    Puck,
    Darwin,
    DarwinAir,
}
impl LegacyVariant {
    pub(crate) const fn protocol(self) -> legacy::Variant {
        match self {
            Self::Nemo => legacy::Variant::Nemo,
            Self::Puck => legacy::Variant::Puck,
            Self::Darwin => legacy::Variant::Darwin,
            Self::DarwinAir => legacy::Variant::DarwinAir,
        }
    }
}

pub(crate) const MEMORY_CHOICES: &[(MemoryModel, &str)] = &[
    (MemoryModel::IconHd, "Mares Icon HD"),
    (MemoryModel::IconHdNet, "Mares Icon HD Net"),
    (MemoryModel::Matrix, "Mares Matrix"),
    (MemoryModel::Puck, "Mares Puck Pro / Puck 2 / Nemo Wide 2"),
    (MemoryModel::Quad, "Mares Quad (256 KiB)"),
    (MemoryModel::QuadLarge, "Mares Quad (1 MiB)"),
    (MemoryModel::QuadAir, "Mares Quad Air"),
    (MemoryModel::Smart, "Mares Smart"),
    (MemoryModel::SmartAir, "Mares Smart Air"),
    (MemoryModel::SmartApnea, "Mares Smart Apnea"),
];
pub(crate) const LEGACY_CHOICES: &[(LegacyVariant, &str)] = &[
    (LegacyVariant::Nemo, "Mares Nemo (push transfer)"),
    (LegacyVariant::Puck, "Mares Puck / Nemo Wide (legacy ASCII)"),
    (LegacyVariant::Darwin, "Mares Darwin / M1 / M2"),
    (LegacyVariant::DarwinAir, "Mares Darwin Air / Airlab"),
];
