//! Decoding one flattened leaf into the value columns.

use vrf_bitio::BitReader;
use vrf_decode::{FieldType, FlattenedField};
use vrf_export::FieldValue;

use super::rules::Leaf;

/// The measured array routes require three finite doubles. The general
/// VectorDouble decoder also accepts non-finite values. Checking all three
/// components here suffices when the formatted value would be discarded.
pub(in crate::sink) fn finite_vector(field: &FlattenedField, retain: bool) -> Option<FieldValue> {
    if field.bit_count != 192 || field.raw_bits.len() != 24 {
        return None;
    }
    for chunk in field.raw_bits.chunks_exact(8) {
        if !f64::from_le_bytes(chunk.try_into().ok()?).is_finite() {
            return None;
        }
    }
    if !retain {
        return Some(FieldValue::None);
    }
    let value =
        vrf_decode::decode_field(FieldType::VectorDouble, &field.raw_bits, field.bit_count).ok()?;
    Some(FieldValue::from_columns(value.into_columns()))
}

/// Decode a typed leaf. A failure is counted and leaves the value absent.
pub(super) fn decode_leaf(
    leaf: Leaf,
    field: &FlattenedField,
    failures: &mut u64,
    retain: bool,
) -> FieldValue {
    let raw = &field.raw_bits;
    let bit_count = field.bit_count;
    let text = match leaf {
        Leaf::Field(field_type) => {
            return decode_leaf_with_stats(field_type, field, failures, retain);
        }
        Leaf::Nested => return FieldValue::None,
        Leaf::WeaponTheme => kill_weapon_theme(raw, bit_count, retain),
        Leaf::Effect(kind) if !retain => {
            let valid = BitReader::with_bit_len(raw, u64::from(bit_count))
                .is_ok_and(|reader| vrf_decode::validate_effect_blob_reader(kind, reader).is_ok());
            if valid {
                return FieldValue::None;
            }
            None
        }
        Leaf::Effect(kind) => vrf_decode::decode_effect_blob_json(kind, raw, bit_count).ok(),
    };
    if text.is_none() {
        *failures = failures.saturating_add(1);
    }
    text.map_or(FieldValue::None, FieldValue::Str)
}

/// A set bit, then an FString whose null terminator is required for every
/// nonzero length (the generic reader tolerates its absence) and checked, a
/// valid character in its slot included, before decoding; nothing may follow.
fn kill_weapon_theme(raw: &[u8], bit_count: u32, retain: bool) -> Option<String> {
    let mut reader = BitReader::with_bit_len(raw, u64::from(bit_count)).ok()?;
    if !reader.read_bit().ok()? {
        return None;
    }
    let value = if retain {
        reader.read_terminated_fstring(64 * 1024).ok()?
    } else {
        reader.validate_terminated_fstring(64 * 1024).ok()?;
        String::new()
    };
    reader.at_end().then_some(value)
}

/// Decode one array leaf with its resolved type. Only the wire bytes and
/// width of this leaf are used, even for an RPC named by its parent.
pub(in crate::sink) fn decode_leaf_with_stats(
    field_type: FieldType,
    field: &FlattenedField,
    failures: &mut u64,
    retain: bool,
) -> FieldValue {
    // Re-encoding a measured reference must reproduce every byte. In
    // particular, a redundant zero group must not turn into a null actor.
    let value = if field_type == FieldType::ObjectNetGuid {
        vrf_decode::replicated::net_guid(&field.raw_bits, field.bit_count)
            .ok()
            .map(|guid| {
                if retain {
                    FieldValue::I64(i64::from(guid))
                } else {
                    FieldValue::None
                }
            })
    } else if retain {
        vrf_decode::decode_field(field_type, &field.raw_bits, field.bit_count)
            .ok()
            .map(|value| FieldValue::from_columns(value.into_columns()))
    } else {
        BitReader::with_bit_len(&field.raw_bits, u64::from(field.bit_count))
            .ok()
            .and_then(|reader| vrf_decode::validate_field_reader(field_type, reader).ok())
            .map(|()| FieldValue::None)
    };
    value.unwrap_or_else(|| {
        *failures = failures.saturating_add(1);
        FieldValue::None
    })
}
