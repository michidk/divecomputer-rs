//! Exact version-name identification of documented binary-memory products.
use super::{
    Model,
    wire::{invalid, version_name},
};
use divecomputer_core::{Error, Result};

/// Binary-memory product identified by the version reply's NUL-padded name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Product {
    name: &'static str,
    code: u16,
    model: Model,
    ble: bool,
}
const PRODUCTS: &[Product] = &[
    Product {
        name: "Matrix",
        code: 0x0f,
        model: Model::Matrix,
        ble: false,
    },
    Product {
        name: "Smart",
        code: 0x10,
        model: Model::Smart,
        ble: true,
    },
    Product {
        name: "Smart Apnea",
        code: 0x10,
        model: Model::SmartApnea,
        ble: true,
    },
    Product {
        name: "Icon HD",
        code: 0x14,
        model: Model::IconHd,
        ble: false,
    },
    Product {
        name: "Icon AIR",
        code: 0x15,
        model: Model::IconHdNet,
        ble: false,
    },
    Product {
        name: "Puck Pro",
        code: 0x18,
        model: Model::Puck,
        ble: true,
    },
    Product {
        name: "Nemo Wide 2",
        code: 0x19,
        model: Model::Puck,
        ble: false,
    },
    Product {
        name: "Puck 2",
        code: 0x1f,
        model: Model::Puck,
        ble: false,
    },
    Product {
        name: "Quad Air",
        code: 0x23,
        model: Model::QuadAir,
        ble: true,
    },
    Product {
        name: "Smart Air",
        code: 0x24,
        model: Model::SmartAir,
        ble: true,
    },
    Product {
        name: "Quad",
        code: 0x29,
        model: Model::Quad,
        ble: true,
    },
];
impl Product {
    /// Matches the exact product name in a complete 140-byte version payload.
    ///
    /// # Errors
    /// Invalid length or padding, unknown or object-protocol product.
    pub fn from_version(version: &[u8]) -> Result<Self> {
        let name = version_name(version)?;
        PRODUCTS
            .iter()
            .copied()
            .find(|product| product.name.as_bytes() == name)
            .ok_or(Error::Unsupported("Mares binary-memory product"))
    }
    /// Exact product name, without NUL padding.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.name
    }
    /// Conventional model code. Smart Apnea shares 0x10 with Smart and requires layout context.
    #[must_use]
    pub const fn code(self) -> u16 {
        self.code
    }
    /// Whether a `BlueLink` Pro BLE route is documented for this product.
    #[must_use]
    pub const fn supports_ble(self) -> bool {
        self.ble
    }
    /// Resolves the log layout. Quad uses the flash-size response in bytes.
    /// `None` explicitly selects the documented 256 KiB fallback after query failure.
    /// Other models ignore the optional Quad size.
    ///
    /// # Errors
    /// Quad sizes other than the documented 256 KiB and 1 MiB layouts.
    pub fn model(self, quad_flash_bytes: Option<u32>) -> Result<Model> {
        if self.model != Model::Quad {
            return Ok(self.model);
        }
        match quad_flash_bytes {
            None | Some(0x40000) => Ok(Model::Quad),
            Some(0x0010_0000) => Ok(Model::QuadLarge),
            _ => Err(invalid("unsupported Quad flash size")),
        }
    }
}
