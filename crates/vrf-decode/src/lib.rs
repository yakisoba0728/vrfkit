//! Type-aware field decoders for Unreal Engine replay primitives: every field
//! update arrives as raw bits, and this crate turns them into typed values.
//!
//! # Design: additive overlay
//!
//! Raw bits are always preserved. A successful decode fills one `value_*`
//! slot; a failure leaves them all `None` and increments an error counter, so
//! an unknown field or a layout change loses nothing, it only lacks a typed
//! value. Nothing here ever substitutes a plausible value for one it could not
//! read.
//!
//! [`decode_field`] reads one declared [`FieldType`]. The type and its reader
//! describe how many bits it consumes. Three optional decoders use the
//! field's name or array shape. They handle RepLayout arrays, named struct
//! blobs and `EffectContainer` arrays. The last of these produces a JSON
//! array in `value_str`.
//!
//! # Module map
//!
//! | Module | What it owns |
//! |--------|--------------|
//! | `types` | The model structs and their `Display` forms |
//! | `decode` | `FieldType`, `DecodedValue` and the dispatch; `scalar` and `geometry` hold the readers |
//! | `ftext` | The strict `FText` history-tree reader |
//! | `overlay` | The `(group_path, field_name)` table, its hash index and the resolution order |
//! | `table` | The overlay table, maintained here; `tools/apply_type_corrections.py` rewrites its counts |
//! | `checksum_table`, `scoped_types` | GENERATED -- never hand-edited |
//! | `array` | The RepLayout dynamic-array walker and the nesting schema |
//! | `structs` | The three named struct blobs, one module each |
//! | `effect` | The `EffectContainer` arrays: framing, elements, JSON |
//! | `wire` | Exact zero padding and minimal packed integers for strict routes |
//! | `connection_status` | Opt-in reader for player connection status arrays |
//! | `cnc` | ClassNetCache RPC framing for groups the replay never declared |
//! | `fastarray` | FastArray custom-delta framing |
//! | `cellular_patch` | Opt-in cellular patch grid RPC decoder |
//! | `continuous_effects` | Opt-in continuous-effect stop decoder |
//! | `damage_assists` | Opt-in AssistsList decoder for damage notifications |
//! | `gameplay_effects` | Opt-in ActiveGameplayEffects item decoder |
//! | `input_event` | Opt-in input capture variant decoder |
//! | `hit_result` | Bounded hit windows and complete tripwire marker pairs |
//! | `melee` | Complete melee impact calls |
//! | `notifications` | Complete halo and timed-bomb notification calls |
//! | `reset_pose` | Opt-in reader for character reset transforms |
//! | `replicated` | Inventory, reward, asset, voice, ability tuning and force-module arrays |
//! | `temporary_death` | Opt-in reader for temporary-death section changes |
//! | `unique_net_id` | Opt-in reader for the observed Riot PlayerState UniqueId |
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
/// Decoder for the `EffectContainer` arrays RPCs carry as `FloatValues` /
/// `ObjectValues` / `VectorValues`, wired into the export through
/// [`effect::decode_effect_blob_json`]. See the module docs.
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

/// Hex fixtures for array, effect and struct-blob tests.
#[cfg(all(test, any(feature = "array", feature = "effect", feature = "structs")))]
pub(crate) mod test_bits {
    /// Bytes from hex digits; whitespace between them is ignored.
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
