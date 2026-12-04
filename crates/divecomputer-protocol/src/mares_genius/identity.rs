//! Version-name identification and object identity from the family specification.
use super::{ObjectTransport, Session};
use crate::mares_iconhd::wire::invalid;
use alloc::string::String;
use divecomputer_core::{Error, Result, bytes::Reader};

/// The two documented Genius-generation BLE command carriages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BleMode {
    /// Transparent stream with fixed-size object segments, used by Genius.
    Fixed,
    /// Whole-notification replies, used by later models.
    Variable,
}

/// A product identified by its exact 16-byte version-name field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Product {
    name: &'static str,
    code: u16,
    mode: BleMode,
}
const PRODUCTS: &[Product] = &[
    Product {
        name: "Genius",
        code: 0x1c,
        mode: BleMode::Fixed,
    },
    Product {
        name: "Puck Air 2",
        code: 0x2d,
        mode: BleMode::Variable,
    },
    Product {
        name: "Sirius",
        code: 0x2f,
        mode: BleMode::Variable,
    },
    Product {
        name: "Quad Ci",
        code: 0x31,
        mode: BleMode::Variable,
    },
    Product {
        name: "Quad2",
        code: 0x32,
        mode: BleMode::Variable,
    },
    Product {
        name: "Sirius L",
        code: 0x33,
        mode: BleMode::Variable,
    },
    Product {
        name: "Puck4",
        code: 0x35,
        mode: BleMode::Variable,
    },
    Product {
        name: "Puck Lite",
        code: 0x35,
        mode: BleMode::Variable,
    },
    Product {
        name: "Puck",
        code: 0x35,
        mode: BleMode::Variable,
    },
    Product {
        name: "Puck Pro U",
        code: 0x35,
        mode: BleMode::Variable,
    },
];
impl Product {
    /// Identifies a BLE product from the complete 140-byte version payload.
    /// Matches the exact product name, including NUL padding. Horizon is serial-only;
    /// binary-memory models sharing this service are not object-protocol products.
    ///
    /// # Errors
    /// Rejects wrong lengths, malformed padding, unknown and non-BLE products.
    pub fn from_version(version: &[u8]) -> Result<Self> {
        let name = version_name(version)?;
        PRODUCTS
            .iter()
            .copied()
            .find(|product| product.name.as_bytes() == name)
            .ok_or(Error::Unsupported(
                "Mares product has no Genius-generation BLE carriage",
            ))
    }
    /// Exact product name reported by the version command.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.name
    }
    /// Numeric product code checked against object 0x2000/02.
    #[must_use]
    pub const fn code(self) -> u16 {
        self.code
    }
    /// Command carriage required after the common version exchange.
    #[must_use]
    pub const fn ble_mode(self) -> BleMode {
        self.mode
    }
}

/// Cross-checked model and serial obtained from device objects.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identity {
    /// Version-name product, verified against object 0x2000/02.
    pub product: Product,
    /// Six ASCII decimal digits at object 0x2000/04 offsets 10..16.
    pub serial: String,
}
impl<L: ObjectTransport> Session<L> {
    /// Reads the model and serial objects using the already selected carriage.
    ///
    /// # Errors
    /// Propagates transport/object errors. Rejects a model contradicting the version
    /// name, missing/truncated serial objects, and non-decimal serial bytes.
    pub async fn identify(&mut self, product: Product) -> Result<Identity> {
        let serial = self.identity_serial(product.code).await?;
        Ok(Identity { product, serial })
    }
    async fn identity_serial(&mut self, code: u16) -> Result<String> {
        let model = self
            .object(0x2000, 2, Some(4))
            .await?
            .ok_or_else(|| invalid("missing model object"))?;
        if Reader::new(&model).u32_le(0)? != u32::from(code) {
            return Err(invalid("model object conflicts with version product"));
        }
        let serial = self
            .object(0x2000, 4, None)
            .await?
            .ok_or_else(|| invalid("missing serial object"))?;
        let serial = Reader::new(&serial).slice(10, 6)?;
        if !serial.iter().all(u8::is_ascii_digit) {
            return Err(invalid("serial must contain six decimal digits"));
        }
        let serial = core::str::from_utf8(serial)
            .map_err(|_| invalid("serial encoding"))?
            .into();
        Ok(serial)
    }
}

fn version_name(version: &[u8]) -> Result<&[u8]> {
    if version.len() != 140 {
        return Err(invalid("version length"));
    }
    let field = Reader::new(version).slice(0x46, 16)?;
    let length = field
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(field.len());
    if !field
        .get(length..)
        .is_some_and(|padding| padding.iter().all(|byte| *byte == 0))
    {
        return Err(invalid("version name padding"));
    }
    let name = field
        .get(..length)
        .ok_or_else(|| invalid("version name length"))?;
    Ok(name)
}

/// Serial-capable object products; Horizon has no documented BLE carriage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CableProduct {
    /// Genius, numeric code 0x1C.
    Genius,
    /// Horizon semi-closed rebreather, numeric code 0x2C.
    Horizon,
}
impl CableProduct {
    /// Numeric product code used to cross-check the identity object.
    #[must_use]
    pub const fn code(self) -> u16 {
        match self {
            Self::Genius => 0x1c,
            Self::Horizon => 0x2c,
        }
    }
}
/// Serial product and six-digit serial, cross-checked against the version name.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CableIdentity {
    /// Product supporting the documented serial carriage.
    pub product: CableProduct,
    /// Six ASCII decimal digits, preserving leading zeros.
    pub serial: String,
}
impl<L: ObjectTransport> Session<L> {
    /// Reads the version and identity objects for Genius or Horizon cable sessions.
    ///
    /// # Errors
    /// Rejects malformed names, non-cable products, identity mismatches and transport errors.
    pub async fn identify_cable(&mut self) -> Result<CableIdentity> {
        let version = self.version().await?;
        let product = match version_name(&version)? {
            b"Genius" => CableProduct::Genius,
            b"Horizon" => CableProduct::Horizon,
            _ => {
                return Err(Error::Unsupported(
                    "Mares product has no documented object cable route",
                ));
            }
        };
        let serial = self.identity_serial(product.code()).await?;
        Ok(CableIdentity { product, serial })
    }
}
