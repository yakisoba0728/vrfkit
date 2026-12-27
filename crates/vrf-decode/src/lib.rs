//! Type-aware readers for Unreal Engine replay fields.
//!
//! [`decode_field`] reads a window of one declared [`FieldType`]. With the
//! `overlay` feature, `resolve_overlay` selects a reader from the live
//! declaration. Missing names, unknown mappings and explicit raw or skip
//! entries have separate counters. Only a failed typed decode increments
//! `decoded_err`. The caller keeps the original window in either case.
//!
//! The [module index](#modules) lists the specialized readers, including
//! [`life_changes`] for complete section arrays. The checksum and scoped
//! lookup tables are generated. Update the source evidence to change them.
//!
//! # Feature flags
//!
//! [`decode_field`] and the model types are always available. The four
//! features below are independent and enabled by default.
//!
//! | Feature | Brings in |
//! |---------|-----------|
//! | `overlay` | `OverlayTable`, `resolve_overlay`, `apply_overlay_resolved`, `OVERLAY_TABLE` and the checksum and scoped tables |
//! | `array` | RepLayout arrays via `decode_struct_array` and schemas such as `COMBAT_ROUNDS_SCHEMA` |
//! | `structs` | Named struct blob decoders in `structs` |
//! | `effect` | `EffectContainer` array decoders in `effect` |
//!
//! Disable `overlay` to leave out the overlay tables when you only need the
//! primitive decoders.

#![forbid(unsafe_code)]

mod decode;
mod format;
mod ftext;
mod types;
mod wire;
pub use wire::{is_zero_padded, measured_version};

pub mod cnc;

pub mod cellular_patch;

pub mod connection_status;

pub mod continuous_effects;

pub mod damage_assists;

/// Numeric FastArray headers, item IDs and raw property windows.
pub mod fastarray;

pub mod gameplay_effects;

pub mod hit_result;
pub mod input_event;
pub mod life_changes;
pub mod melee;
pub mod notifications;

pub mod replicated;
pub mod reset_pose;

pub mod temporary_death;

pub mod unique_net_id;

#[cfg(feature = "array")]
mod array;
#[cfg(feature = "overlay")]
mod checksum_table;
#[cfg(feature = "effect")]
pub mod effect;
#[cfg(any(feature = "effect", feature = "structs"))]
mod framing;
#[cfg(feature = "overlay")]
mod overlay;
#[cfg(feature = "overlay")]
mod scoped_types;
#[cfg(feature = "structs")]
pub mod structs;
#[cfg(feature = "overlay")]
mod table;
#[cfg(test)]
mod tests;

pub use decode::{DecodeError, DecodedValue, FieldType, decode_field, validate_field_reader};
pub use ftext::{
    FTextArgument, FTextArgumentValue, FTextName, FTextNumberFormat, FTextTree, FTextTreeError,
    decode_ftext_tree,
};
pub use types::{
    FQuat, FRepMovement, FRotator, FTransform, FVector, RotatorQuantization, VectorQuantization,
};

#[cfg(feature = "array")]
pub use array::{
    ABILITY_CASTS_SCHEMA, ABILITY_EFFECTS_SCHEMA, ArrayDecodeStats, ArrayFieldSchema, ArrayMember,
    COMBAT_ROUNDS_SCHEMA, COMBAT_ROUNDS_SCHEMA_1310, FlattenedField, LIFE_CHANGE_BY_SECTION_SCHEMA,
    LIFE_CHANGE_DAMAGE_SCHEMA, LIFE_CHANGE_DAMAGE_SCHEMA_1310, LIFE_CHANGE_SECTION_SCHEMA,
    LIFE_CHANGE_TEMPORARY_DEATH_POINT_SCHEMA_1310, MAX_ELEMENTS, MAX_FIELDS_PER_ELEMENT,
    MAX_RECURSION_DEPTH, MAX_TOTAL_LEAVES, MAX_TOTAL_PATH_BYTES, StructArrayDecoder,
    decode_object_ref_array, decode_object_ref_array_with_stats, decode_struct_array,
    decode_struct_array_exact, decode_unique_object_ref_array,
};
#[cfg(feature = "overlay")]
pub use checksum_table::CHECKSUM_TYPES;
#[cfg(feature = "effect")]
pub use effect::{
    EffectArrayKind, EffectBlobError, decode_effect_blob_json, validate_effect_blob_reader,
};
#[cfg(feature = "overlay")]
pub use overlay::{
    DecodeErrorKind, GroupHashState, MAX_OVERLAY_ERROR_BUCKETS, OverlayEntry, OverlayErrorReport,
    OverlayErrorRow, OverlayHandleEntry, OverlayResolution, OverlayResult, OverlayStats,
    OverlayTable, apply_overlay_resolved, canonical_group, group_hash_state, lookup_checksum,
    resolve_field_type_with_checksum, resolve_field_type_with_checksum_hashed, resolve_overlay,
    validate_overlay_resolved,
};
#[cfg(feature = "overlay")]
pub use table::{OVERLAY_HANDLE_TABLE, OVERLAY_TABLE};

#[cfg(test)]
pub(crate) mod test_bits {
    use vrf_testkit::{BitWrite, BitWriter};

    pub(crate) fn array(count: u32, rows: impl IntoIterator<Item = (u32, BitWriter)>) -> BitWriter {
        let mut w = BitWriter::new();
        w.int_packed(count);
        for (index, fields) in rows {
            w.int_packed(index + 1).extend_bits(&fields).int_packed(0);
        }
        w.int_packed(0);
        w
    }

    pub(crate) fn overlong(bits: &[bool], start: usize) -> BitWriter {
        assert!(!bits[start]);
        let mut bad = bits.to_vec();
        bad[start] = true;
        bad.splice(start + 8..start + 8, [false; 8]);
        bad
    }

    pub(crate) fn field(w: &mut BitWriter, handle: u32, bits: &[bool]) {
        w.int_packed(handle + 1)
            .int_packed(bits.len() as u32)
            .extend_bits(bits);
    }

    #[cfg(any(feature = "array", feature = "effect", feature = "structs"))]
    pub(crate) fn hex(digits: &str) -> Vec<u8> {
        let clean: Vec<u8> = digits
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        assert!(
            clean.len() % 2 == 0,
            "odd number of hex digits in {digits:?}"
        );
        clean
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }
}
