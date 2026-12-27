//! Sparse FloatValues, ObjectValues and VectorValues arrays used by effect
//! RPCs and ServerActiveEffects. Element indices and member handles are
//! one-based packed integers on the wire. Zero closes each list. Payload
//! widths count bits, including unaligned windows.
//!
//! The lower member is a pass-local gameplay tag. The higher one is an
//! f32, an object reference or three f64s. The handle pair varies with
//! the declaring function. Use [`scan_element_handles`] for an unknown
//! pair, or decode with the handles verified from the local declaration.
//!
//! Give each decoder a reader bounded to the array. The typed readers skip
//! unknown handles and can leave residual bits. Check the final cursor or use
//! [`validate_effect_blob_reader`] for strict framing and finite JSON values.
//!
//! [`decode_effect_blob_json`] preserves sparse indices. A failed JSON
//! projection leaves the replay's raw field available.

mod elements;
mod framing;
mod json;
#[cfg(test)]
mod tests;

pub use elements::{
    EffectData, EffectDataFloat, EffectDataObject, EffectDataVector, decode_effect_floats,
    decode_effect_floats_at, decode_effect_objects, decode_effect_objects_at,
    decode_effect_vectors, decode_effect_vectors_at,
};
pub use framing::scan_element_handles;
pub use json::{decode_effect_blob_json, validate_effect_blob_reader};

/// Errors that can occur while decoding an effect array blob.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EffectBlobError {
    #[error("bit read: {0}")]
    BitIo(#[from] vrf_bitio::BitError),
    #[error("array count {count} exceeds maximum {max}")]
    ArrayCountTooLarge { count: u32, max: u32 },
    #[error("element index {index} >= declared count {count}")]
    IndexOutOfBounds { index: u32, count: u32 },
    /// A repeat would overwrite the earlier element.
    #[error("element index {index} does not follow {previous}")]
    NonAscendingIndex { index: u32, previous: u32 },
    #[error("field payload {bits} bits exceeds remaining {remaining}")]
    PayloadTooLarge { bits: u32, remaining: u64 },
    /// A guard against endless field loops.
    #[error("too many fields in element ({context})")]
    TooManyFields { context: &'static str },
    #[error("declared {bits} bits but buffer holds {available}")]
    BitLengthExceedsBuffer { bits: u32, available: u64 },
    /// A blob in this format consumes its window exactly; a payload that is
    /// not this format usually parses into something plausible and leaves a
    /// tail. A sub-byte tail counts too: `bit_count` excludes padding.
    #[error("{remaining} bits left after terminator")]
    ResidualBits { remaining: u64 },
    /// JSON has no literal for NaN or an infinity, and `null` or `0` would
    /// fabricate, so the blob is rejected.
    #[error("element {index} is a non-finite float")]
    NonFiniteFloat { index: usize },
    /// Checked before the read, which would otherwise run past a short field
    /// into the next.
    #[error("{context}: expected a {expected}-bit payload, found {found}")]
    UnexpectedPayloadWidth {
        context: &'static str,
        expected: u32,
        found: u32,
    },
    /// Every element carries a tag and a value; two is what makes the handle
    /// pair derivable.
    #[error("element has {found} field(s), expected 2")]
    ElementFieldCount { found: u32 },
    #[error("field handles {first} and {second} are not adjacent")]
    NonAdjacentHandles { first: u32, second: u32 },
    #[error("handle base {found} contradicts {expected} seen earlier")]
    InconsistentHandleBase { expected: u32, found: u32 },
    #[error("field declared {declared} bits but its type read {consumed}")]
    PayloadOverread { declared: u32, consumed: u64 },
    /// See `settle_field` in `effect/framing.rs`.
    #[error("field declared {declared} bits but its type read only {consumed}")]
    PayloadUnderread { declared: u32, consumed: u64 },
    /// The array is sparse, so without this check a truncated payload would
    /// render its missing elements as absent and pass for a complete one.
    #[error("{context} ended without its terminator")]
    MissingTerminator { context: &'static str },
    /// See `consume_trailing_terminator` in `effect/framing.rs`.
    #[error("trailing terminator byte is {value}, expected 0")]
    NonZeroTerminator { value: u32 },
}

pub type Result<T> = core::result::Result<T, EffectBlobError>;

/// Adjacent tag and value handles within a single array declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectHandles {
    /// Handle of the `FGameplayTag` member. Always the lower of the two.
    pub tag: u32,
    /// Handle of the value member. Always `tag + 1`.
    pub value: u32,
}

impl EffectHandles {
    /// Pair with tag handle `base`. The upper handle saturates at `u32::MAX`.
    #[must_use]
    pub const fn from_base(base: u32) -> Self {
        Self {
            tag: base,
            value: base.saturating_add(1),
        }
    }
}

/// The `FEffectData{Float,Object,Vector}` handles in
/// `ReplayPlayContinuousEffectAtLocation`, which the pinned vectors use.
const FLOAT_HANDLES: EffectHandles = EffectHandles::from_base(7);
const OBJECT_HANDLES: EffectHandles = EffectHandles::from_base(15);
const VECTOR_HANDLES: EffectHandles = EffectHandles::from_base(11);

/// Which `FEffectData*` element type a blob carries. The three share one
/// framing and differ only in the value decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectArrayKind {
    /// `TArray<FEffectDataFloat>`, declared as `FloatValues`.
    Float,
    /// `TArray<FEffectDataObject>`, declared as `ObjectValues`.
    Object,
    /// `TArray<FEffectDataVector>`, declared as `VectorValues`.
    Vector,
}

impl EffectArrayKind {
    /// Identify by parameter name. Indices vary across functions.
    #[must_use]
    pub fn from_param_name(name: &str) -> Option<Self> {
        match name {
            "FloatValues" => Some(Self::Float),
            "ObjectValues" => Some(Self::Object),
            "VectorValues" => Some(Self::Vector),
            _ => None,
        }
    }
}
