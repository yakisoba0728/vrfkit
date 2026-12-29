#![forbid(unsafe_code)]

use vrf_base::Cursor;
use vrf_decode::{DecodedValue, EffectArrayKind, FVector, FieldType, FlattenedField};
use vrf_records::FieldValue;

#[derive(Clone, Copy)]
pub(super) enum Leaf {
    Scalar(FieldType),
    Weapon,
    Effect(EffectArrayKind),
    Nested,
}

pub(in crate::packet) fn vector(field: &FlattenedField, rows: bool) -> Option<FieldValue> {
    let point = FVector::from_finite_doubles(&field.raw_bits, field.bit_count)?;
    Some(if rows {
        DecodedValue::from(point).into()
    } else {
        FieldValue::None
    })
}

fn window(field: &FlattenedField) -> Option<Cursor<'_>> {
    Cursor::with_bit_len(&field.raw_bits, field.bit_count.into()).ok()
}

fn primitive(ty: FieldType, field: &FlattenedField, rows: bool) -> Option<FieldValue> {
    let data = &field.raw_bits;
    let bits = field.bit_count;
    if ty == FieldType::ObjectNetGuid {
        let guid = vrf_decode::replicated::net_guid(data, bits).ok()?;
        return Some(if rows {
            FieldValue::I64(guid.into())
        } else {
            FieldValue::None
        });
    }
    if rows {
        vrf_decode::decode_field(ty, data, bits)
            .ok()
            .map(Into::into)
    } else {
        vrf_decode::validate_field_reader(ty, window(field)?).ok()?;
        Some(FieldValue::None)
    }
}

fn special(leaf: Leaf, field: &FlattenedField, rows: bool) -> Option<FieldValue> {
    match leaf {
        Leaf::Scalar(ty) => primitive(ty, field, rows),
        Leaf::Nested => Some(FieldValue::None),
        Leaf::Weapon => {
            let mut r = window(field)?;
            if !r.read_bit().ok()? {
                return None;
            }
            let value = if rows {
                FieldValue::Str(r.read_terminated_fstring(65536).ok()?)
            } else {
                r.validate_terminated_fstring(65536).ok()?;
                FieldValue::None
            };
            r.at_end().then_some(value)
        }
        Leaf::Effect(kind) if rows => {
            vrf_decode::decode_effect_blob_json(kind, &field.raw_bits, field.bit_count)
                .ok()
                .map(FieldValue::Str)
        }
        Leaf::Effect(kind) => {
            vrf_decode::validate_effect_blob_reader(kind, window(field)?).ok()?;
            Some(FieldValue::None)
        }
    }
}

pub(super) fn decode(
    leaf: Leaf,
    field: &FlattenedField,
    errors: &mut u64,
    rows: bool,
) -> FieldValue {
    special(leaf, field, rows).unwrap_or_else(|| {
        *errors = errors.saturating_add(1);
        FieldValue::None
    })
}

pub(in crate::packet) fn scalar(
    ty: FieldType,
    field: &FlattenedField,
    errors: &mut u64,
    rows: bool,
) -> FieldValue {
    decode(Leaf::Scalar(ty), field, errors, rows)
}
