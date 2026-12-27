use super::{Reader, Result};
use crate::checksum::CRC_16_ARC;
use crate::error::invalid;
use alloc::vec::Vec;
#[derive(Clone)]
struct Definition {
    big: bool,
    global: u16,
    fields: Vec<(u8, usize, u8)>,
    developer: usize,
}
pub(super) struct Field<'a> {
    pub number: u8,
    base: u8,
    data: &'a [u8],
    big: bool,
}
impl Field<'_> {
    fn unsigned(&self) -> Option<u64> {
        let size = match self.base {
            0 | 1 | 2 | 10 | 13 => 1,
            3 | 4 | 11 => 2,
            5 | 6 | 8 | 12 => 4,
            9 | 14 | 15 | 16 => 8,
            _ => return None,
        };
        if self.data.len() != size {
            return None;
        }
        let mut value = 0u64;
        for (index, byte) in self.data.iter().enumerate() {
            let shift = if self.big {
                size.saturating_sub(index).saturating_sub(1)
            } else {
                index
            };
            value |= u64::from(*byte) << shift.saturating_mul(8);
        }
        let invalid = match self.base {
            1 => 0x7f,
            3 => 0x7fff,
            5 => 0x7fff_ffff,
            14 => 0x7fff_ffffffffffff,
            10 | 11 | 12 | 16 => 0,
            _ => u64::MAX >> (8usize.saturating_sub(size).saturating_mul(8)),
        };
        if value == invalid { None } else { Some(value) }
    }
    fn signed(&self) -> Option<i64> {
        let value = self.unsigned()?;
        match self.base {
            1 => Some(i64::from(i8::from_ne_bytes([u8::try_from(value).ok()?]))),
            3 => Some(i64::from(i16::from_ne_bytes(
                u16::try_from(value).ok()?.to_ne_bytes(),
            ))),
            5 => Some(i64::from(i32::from_ne_bytes(
                u32::try_from(value).ok()?.to_ne_bytes(),
            ))),
            14 => Some(i64::from_ne_bytes(value.to_ne_bytes())),
            _ => i64::try_from(value).ok(),
        }
    }
}
pub(super) fn number(fields: &[Field<'_>], id: u8) -> Option<u64> {
    fields.iter().find(|field| field.number == id)?.unsigned()
}
pub(super) fn signed(fields: &[Field<'_>], id: u8) -> Option<i64> {
    fields.iter().find(|field| field.number == id)?.signed()
}
/// Reads a float32 scalar with the definition's byte order and all-ones nil value.
pub(super) fn float32(fields: &[Field<'_>], id: u8) -> Result<Option<f32>> {
    let Some(field) = fields.iter().find(|field| field.number == id) else {
        return Ok(None);
    };
    if field.base != 8 || field.data.len() != 4 {
        return Err(invalid("FIT float32 scalar type or length"));
    }
    field
        .unsigned()
        .map(|bits| {
            u32::try_from(bits)
                .map(f32::from_bits)
                .map_err(|_| invalid("FIT float32 bits"))
        })
        .transpose()
}
/// Selects one uint32 array entry using the definition's byte order and nil value.
pub(super) fn u32_at(fields: &[Field<'_>], id: u8, index: usize) -> Result<Option<u32>> {
    let Some(field) = fields.iter().find(|field| field.number == id) else {
        return Ok(None);
    };
    if field.base != 6 || field.data.len() % 4 != 0 {
        return Err(invalid("FIT uint32 array type or length"));
    }
    let offset = index
        .checked_mul(4)
        .ok_or_else(|| invalid("FIT array index"))?;
    let end = offset
        .checked_add(4)
        .ok_or_else(|| invalid("FIT array end"))?;
    let Some(data) = field.data.get(offset..end) else {
        return Ok(None);
    };
    let element = Field {
        number: id,
        base: field.base,
        data,
        big: field.big,
    };
    element
        .unsigned()
        .map(|value| u32::try_from(value).map_err(|_| invalid("FIT uint32 value")))
        .transpose()
}
/// Reads a NUL-terminated FIT UTF-8 string without exposing field storage.
pub(super) fn text<'a>(fields: &[Field<'a>], id: u8) -> Result<Option<&'a str>> {
    let Some(field) = fields
        .iter()
        .find(|field| field.number == id && field.base == 7)
    else {
        return Ok(None);
    };
    let end = field
        .data
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(field.data.len());
    let value = core::str::from_utf8(
        field
            .data
            .get(..end)
            .ok_or_else(|| invalid("FIT string length"))?,
    )
    .map_err(|_| invalid("FIT string UTF-8"))?;
    Ok((!value.is_empty()).then_some(value))
}
/// Walks validated FIT definitions and records without depending on std or a runtime.
pub(super) fn visit(
    data: &[u8],
    mut visitor: impl FnMut(u16, &[Field<'_>], Option<u32>) -> Result<()>,
) -> Result<()> {
    let r = Reader::new(data);
    let header = usize::from(r.u8(0)?);
    if !matches!(header, 12 | 14) || r.slice(8, 4)? != b".FIT" {
        return Err(invalid("FIT header"));
    }
    let length = usize::try_from(r.u32_le(4)?).map_err(|_| invalid("FIT data size"))?;
    let end = header
        .checked_add(length)
        .ok_or_else(|| invalid("FIT size overflow"))?;
    if data.len() != end.saturating_add(2) || CRC_16_ARC.checksum(data) != 0 {
        return Err(invalid("FIT length or file CRC"));
    }
    if header == 14 && r.u16_le(12)? != 0 && CRC_16_ARC.checksum(r.slice(0, 12)?) != r.u16_le(12)? {
        return Err(invalid("FIT header CRC"));
    }
    let mut definitions: [Option<Definition>; 16] = core::array::from_fn(|_| None);
    let mut offset = header;
    let mut timestamp = None;
    while offset < end {
        let head = r.u8(offset)?;
        offset = offset.saturating_add(1);
        let compressed = head & 128 != 0;
        let local = usize::from(if compressed {
            (head >> 5) & 3
        } else {
            head & 15
        });
        if !compressed && head & 64 != 0 {
            if head & 16 != 0 {
                return Err(invalid("FIT reserved header bit"));
            }
            let (definition, next) = definition(r, offset, head)?;
            offset = next;
            *definitions
                .get_mut(local)
                .ok_or_else(|| invalid("FIT local definition"))? = Some(definition);
        } else {
            let definition = definitions
                .get(local)
                .and_then(Option::as_ref)
                .ok_or_else(|| invalid("FIT undefined local message"))?;
            let implicit = if compressed {
                let previous: u32 = timestamp
                    .ok_or_else(|| invalid("compressed timestamp before full timestamp"))?;
                let candidate = (previous & !31) | u32::from(head & 31);
                Some(if candidate < previous {
                    candidate
                        .checked_add(32)
                        .ok_or_else(|| invalid("timestamp rollover"))?
                } else {
                    candidate
                })
            } else {
                None
            };
            let mut values = Vec::new();
            for (number, size, base) in &definition.fields {
                if compressed && *number == 253 {
                    if *size != 4 || *base != 6 {
                        return Err(invalid("compressed timestamp definition"));
                    }
                    continue;
                }
                let bytes = r.slice(offset, *size)?;
                offset = offset.saturating_add(*size);
                values.push(Field {
                    number: *number,
                    base: *base,
                    data: bytes,
                    big: definition.big,
                });
            }
            offset = offset.saturating_add(definition.developer);
            if offset > end {
                return Err(invalid("FIT record exceeds data section"));
            }
            let current =
                implicit.or_else(|| number(&values, 253).and_then(|v| u32::try_from(v).ok()));
            if let Some(value) = current {
                timestamp = Some(value);
            }
            visitor(definition.global, &values, current)?;
        }
        if offset > end {
            return Err(invalid("FIT definition exceeds data section"));
        }
    }
    Ok(())
}

fn definition(r: Reader<'_>, mut offset: usize, head: u8) -> Result<(Definition, usize)> {
    let architecture = r.u8(offset.saturating_add(1))?;
    if architecture > 1 {
        return Err(invalid("FIT architecture"));
    }
    let big = architecture == 1;
    let global = if big {
        r.u16_be(offset.saturating_add(2))?
    } else {
        r.u16_le(offset.saturating_add(2))?
    };
    let count = usize::from(r.u8(offset.saturating_add(4))?);
    offset = offset.saturating_add(5);
    let mut fields = Vec::new();
    for bytes in r.slice(offset, count.saturating_mul(3))?.as_chunks::<3>().0 {
        let field = Reader::new(bytes);
        let size = usize::from(field.u8(1)?);
        if size == 0 {
            return Err(invalid("FIT zero field size"));
        }
        fields.push((field.u8(0)?, size, field.u8(2)? & 31));
    }
    offset = offset.saturating_add(count.saturating_mul(3));
    let mut developer = 0usize;
    if head & 32 != 0 {
        let count = usize::from(r.u8(offset)?);
        offset = offset.saturating_add(1);
        for bytes in r.slice(offset, count.saturating_mul(3))?.as_chunks::<3>().0 {
            developer = developer.saturating_add(usize::from(Reader::new(bytes).u8(1)?));
        }
        offset = offset.saturating_add(count.saturating_mul(3));
    }
    Ok((
        Definition {
            big,
            global,
            fields,
            developer,
        },
        offset,
    ))
}

#[cfg(test)]
mod field_tests {
    use super::*;
    #[test]
    fn float32_scalar_honors_byte_order_and_nil() -> Result<()> {
        for big in [false, true] {
            for (bits, expected) in [(1023.5f32.to_bits(), Some(1023.5)), (u32::MAX, None)] {
                let data = if big {
                    bits.to_be_bytes()
                } else {
                    bits.to_le_bytes()
                };
                let fields = [Field {
                    number: 5,
                    base: 8,
                    data: &data,
                    big,
                }];
                assert_eq!(float32(&fields, 5)?, expected);
            }
        }
        Ok(())
    }
    #[test]
    fn uint32_array_slots_honor_byte_order_and_nil_without_scalar_truncation() -> Result<()> {
        for big in [false, true] {
            let data = [3600u32, 7200, u32::MAX]
                .into_iter()
                .flat_map(|value| {
                    if big {
                        value.to_be_bytes()
                    } else {
                        value.to_le_bytes()
                    }
                })
                .collect::<Vec<_>>();
            let fields = [Field {
                number: 2,
                base: 6,
                data: &data,
                big,
            }];
            assert_eq!(number(&fields, 2), None);
            assert_eq!(u32_at(&fields, 2, 0)?, Some(3600));
            assert_eq!(u32_at(&fields, 2, 1)?, Some(7200));
            assert_eq!(u32_at(&fields, 2, 2)?, None);
            assert_eq!(u32_at(&fields, 2, 3)?, None);
        }
        Ok(())
    }
}
