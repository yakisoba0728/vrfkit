#![forbid(unsafe_code)]

//! Decoding of bounded replay payloads and optional, declaration-checked
//! observations. Raw evidence and typed companion values remain independent.

pub mod movement;
mod routes;
pub use movement::{MovementMode, RpcDecodeReport, RpcDecodeResult};
pub use routes::Routes;
pub use vrf_data::{BuildId, Catalog, Route, Scope, measured_version};

mod ftext;
mod geometry;
mod scalar;
pub use ftext::{
    FTextArgument, FTextArgumentValue, FTextName, FTextNumberFormat, FTextTree, FTextTreeError,
    decode_ftext_tree,
};
pub use geometry::{FQuat, FRepMovement, FRotator, FTransform, FVector};
pub use scalar::{DecodeError, DecodedValue, decode_field, decode_span, validate_field_reader};
pub use vrf_data::{FieldType, RotatorQuantization, VectorQuantization};

pub mod overlay;
pub use overlay::{
    CHECKSUM_TYPES, DecodeErrorKind, GroupHashState, MAX_OVERLAY_ERROR_BUCKETS,
    OVERLAY_HANDLE_TABLE, OVERLAY_TABLE, OverlayEntry, OverlayErrorReport, OverlayErrorRow,
    OverlayHandleEntry, OverlayResolution, OverlayResult, OverlayStats, OverlayTable,
    apply_overlay_resolved, canonical_group, group_hash_state, lookup_checksum,
    resolve_field_type_with_checksum, resolve_field_type_with_checksum_hashed, resolve_overlay,
    validate_overlay_resolved,
};

pub mod array;
pub use array::*;
/// True only for exact storage with all unused high bits clear.
pub fn is_zero_padded(raw: &[u8], bits: u32) -> bool {
    raw.len() == bits.div_ceil(8) as usize
        && (bits % 8 == 0 || raw.last().is_some_and(|b| b >> (bits % 8) == 0))
}
pub mod cnc;
pub mod connection_status;
pub mod effect;
pub mod fastarray;
pub mod replicated;
pub mod structs;
pub mod unique_net_id;
pub use effect::{
    EffectArrayKind, EffectBlobError, decode_effect_blob_json, validate_effect_blob_reader,
};
pub mod cellular_patch;
pub mod continuous_effects;
pub mod damage_assists;
pub mod doors;
pub mod gameplay_effects;
pub mod hit_result;
pub mod input_event;
pub mod life_changes;
pub mod melee;
pub mod notifications;
pub mod reset_pose;
mod strict;
pub mod temporary_death;
pub mod wire;
pub use wire::aliases;
pub use wire::{
    ArmorUpdate, Call, Capture, Counts, Error, FiringParameters, GameplayEffectSource,
    LocationPlay, Observation, Resurrection, RouteCounts, Value, WireInput, health,
};
pub use wire::{LiveSchema, Packet, enums, reflection};
