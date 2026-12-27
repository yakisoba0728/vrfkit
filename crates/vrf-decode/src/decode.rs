//! [`FieldType`] and raw bits in, [`DecodedValue`] or [`DecodeError`] out. The
//! readers live in [`scalar`] (primitives) and [`geometry`] (vectors, rotators,
//! transforms). `table.rs` names `crate::decode::FieldType` by path, so this
//! module keeps its path.

mod geometry;
pub(crate) use geometry::read_fixed_vector_normal;
pub(crate) mod scalar;

use vrf_bitio::BitReader;

use crate::ftext::{
    FTextTree, STRING_TABLE_HISTORY, decode_ftext_tree_from, validate_text_history,
};
use crate::types::{FVector, Geometry};

/// Every primitive type the overlay can decode. Parametric variants carry
/// their configuration inline, so the overlay table needs no side data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FieldType {
    Bool,
    Byte,
    EnumByte,
    Int32,
    UInt32,
    /// `FEffectID::EffectID` is one: its checksum reproduces only as `int64`,
    /// so `tools/apply_type_corrections.py` retypes the descriptors' `UInt64`.
    Int64,
    UInt64,
    Float,
    Double,
    FString,
    /// The key of a string-table `FText` (history 11); any other history is
    /// refused.
    FText,
    /// A whole `FText` history tree ([`crate::decode_ftext_tree`]) as JSON, for
    /// properties that send histories other than 11 (the empty 255 most often).
    FTextTree,
    FName,
    /// `FUniqueNetIdRepl` as replicated on `BombPlayerState.UniqueId` and
    /// `OwnerExclusivePlayerInfo.SubjectUniqueId`: one prefix byte, then two
    /// FStrings (type and id), rendered as compact JSON. Every measured row is
    /// 408 bits with prefix 248 (`0xF8`), type `Riot` and a UUID id.
    UniqueNetIdRepl,
    ObjectNetGuid,
    Guid,
    SerializedInt {
        max: u32,
    },
    EnumRemainingBits,
    GameplayTag,
    ByteArray {
        max_bytes: u32,
    },
    VectorFloat,
    VectorDouble,
    VectorNetQuantize {
        scale: u32,
    },
    VectorNetQuantizeNormal,
    RotationShort,
    RotationByte,
    Transform,
    /// `FRepMovement`. Both parameters are per-class choices the wire does not
    /// carry: [`crate::types::RotatorQuantization`] and
    /// [`crate::types::VectorQuantization`].
    RepMovement {
        rotation: crate::types::RotatorQuantization,
        location: crate::types::VectorQuantization,
    },
    /// The stationary subset of `FRepMovement` with three absent rotation
    /// components. Reject even a present zero. Its width is unmeasured.
    StationaryRepMovement {
        location: crate::types::VectorQuantization,
    },
    /// Dynamic arrays and custom decoders -- not decoded, raw_bits suffices.
    Raw,
    /// Explicitly skipped fields (`.Ignore()` in descriptors).
    Skip,
}

/// The result of a successful decode: one of the four `value_*` columns.
#[derive(Debug, Clone, PartialEq)]
pub enum DecodedValue {
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(String),
}

impl DecodedValue {
    /// The `(value_i64, value_f64, value_bool, value_str)` columns, exactly one
    /// of them `Some`.
    #[must_use]
    pub fn into_columns(self) -> (Option<i64>, Option<f64>, Option<bool>, Option<String>) {
        match self {
            Self::I64(v) => (Some(v), None, None, None),
            Self::F64(v) => (None, Some(v), None, None),
            Self::Bool(v) => (None, None, Some(v), None),
            Self::Str(v) => (None, None, None, Some(v)),
        }
    }
}

/// Decode failure. Non-fatal: the field stays as raw_bits only.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("bit read error: {0}")]
    BitIo(#[from] vrf_bitio::BitError),
    #[error("not fully consumed: {remaining} bits left after decode")]
    NotFullyConsumed { remaining: u64 },
    #[error("field type is Raw/Skip -- no decode attempted")]
    RawOrSkip,
    /// Refused rather than sign-flipped into a plausible negative `i64`.
    #[error("unsigned value {value} (0x{value:016X}) exceeds i64::MAX")]
    UnsignedOverflow { value: u64 },
    /// A geometry component decoded to `NaN` or an infinity; see
    /// [`crate::types::FRepMovement`]'s `Display` for why it is not coerced.
    #[error("{context} component is not finite")]
    NonFiniteComponent { context: &'static str },
    #[error("quantized vector scale must be non-zero, got {scale}")]
    InvalidQuantizationScale { scale: u32 },
    #[error("FRepMovement is outside the measured stationary layout")]
    UnsupportedStationaryMovement,
    /// Unreal defines no display spelling for a negative instance number.
    #[error("FName instance number must be non-negative, got {number}")]
    InvalidFNameNumber { number: i32 },
    /// A valid `FText` tree of a history `FieldType::FText` has no key for.
    #[error("FText history {history_type} carries no string-table key")]
    UnsupportedTextHistory { history_type: u8 },
    /// Fires before any payload byte is read, so it is not a layout mismatch:
    /// the fix is raising the table's `max_bytes`.
    #[error("byte array declared {declared} bytes, exceeding the {max} configured for this field")]
    ByteArrayLengthCapExceeded { declared: u32, max: u32 },
    #[error("FText tree: {0}")]
    FTextTree(crate::FTextTreeError),
}

/// Decode raw bits according to the given [`FieldType`]. `Raw` and `Skip` are
/// [`DecodeError::RawOrSkip`]; bits left over are
/// [`DecodeError::NotFullyConsumed`], a layout mismatch such as version drift.
pub fn decode_field(
    field_type: FieldType,
    data: &[u8],
    bit_count: u32,
) -> Result<DecodedValue, DecodeError> {
    decode_exact(
        field_type,
        BitReader::with_bit_len(data, u64::from(bit_count))?,
    )
}

/// Check the entire unread window with the same rules as [`decode_field`].
/// Error positions are relative to the supplied cursor. Limit the reader to
/// the field's declared width so the window excludes any following padding.
/// The decoder checks strings and geometry without formatting the result.
#[inline]
pub fn validate_field_reader(
    field_type: FieldType,
    mut reader: BitReader<'_>,
) -> Result<(), DecodeError> {
    decode_exact(field_type, reader.sub_reader(reader.bits_remaining())?)
}

// The same reader and exact-consumption check serve both modes. A stats-only
// walk still checks the encoding of every string and the full geometry or
// text structure. It can omit formatting and storage for discarded values.
trait FieldOutput {
    const RETAIN: bool;
    fn scalar(value: DecodedValue) -> Self;
    fn formatted(value: impl RenderValue) -> Self;
}

impl FieldOutput for DecodedValue {
    const RETAIN: bool = true;
    fn scalar(value: DecodedValue) -> Self {
        value
    }
    fn formatted(value: impl RenderValue) -> Self {
        Self::Str(value.render_string())
    }
}

impl From<FVector> for DecodedValue {
    fn from(value: FVector) -> Self {
        Self::formatted(value)
    }
}

impl FieldOutput for () {
    const RETAIN: bool = false;
    fn scalar(_: DecodedValue) {}
    fn formatted(_: impl RenderValue) {}
}

fn decode_exact<T: FieldOutput>(
    field_type: FieldType,
    mut reader: BitReader<'_>,
) -> Result<T, DecodeError> {
    let value = dispatch_decode::<T>(field_type, &mut reader)?;
    // No exemption, not even for `EnumRemainingBits`: leftover bits are an error.
    match reader.bits_remaining() {
        0 => Ok(value),
        remaining => Err(DecodeError::NotFullyConsumed { remaining }),
    }
}

fn dispatch_decode<T: FieldOutput>(ft: FieldType, r: &mut BitReader<'_>) -> Result<T, DecodeError> {
    use DecodedValue::{Bool, F64, I64, Str};
    let value = match ft {
        FieldType::Bool => Bool(r.read_bit()?),
        FieldType::Byte | FieldType::EnumByte => scalar::decode_byte(r)?,
        FieldType::Int32 => I64(i64::from(r.read_i32()?)),
        FieldType::UInt32 => I64(i64::from(r.read_u32()?)),
        // Two's complement: every bit pattern is a value.
        FieldType::Int64 => I64(r.read_u64()? as i64),
        FieldType::UInt64 => scalar::decode_u64(r)?,
        FieldType::Float => F64(f64::from(r.read_f32()?)),
        FieldType::Double => F64(r.read_f64()?),
        FieldType::FString => Str(scalar::read_string(r, 64 * 1024, T::RETAIN)?),
        FieldType::FTextTree if T::RETAIN => {
            return Ok(T::formatted(
                decode_ftext_tree_from(r).map_err(DecodeError::FTextTree)?,
            ));
        }
        FieldType::FText | FieldType::FTextTree => {
            let mut key = String::new();
            let history_type = validate_text_history(r, T::RETAIN.then_some(&mut key))
                .map_err(DecodeError::FTextTree)?;
            if ft == FieldType::FText && history_type != STRING_TABLE_HISTORY {
                return Err(DecodeError::UnsupportedTextHistory { history_type });
            }
            Str(key)
        }
        FieldType::FName => Str(scalar::read_fname::<DecodeError>(r, 64 * 1024, T::RETAIN)?),
        FieldType::UniqueNetIdRepl => Str(scalar::read_unique_net_id_repl(r, T::RETAIN)?),
        // Both are wire IntPacked values; only the declared type tells them apart.
        FieldType::ObjectNetGuid | FieldType::GameplayTag => I64(i64::from(r.read_int_packed()?)),
        FieldType::Guid => Str(scalar::read_guid(r, T::RETAIN)?),
        FieldType::SerializedInt { max } => I64(i64::from(r.read_serialized_int(max)?)),
        FieldType::EnumRemainingBits => scalar::decode_enum_remaining_bits(r)?,
        FieldType::ByteArray { max_bytes } => {
            Str(scalar::read_byte_array_hex(r, max_bytes, T::RETAIN)?)
        }
        FieldType::VectorFloat => return Ok(T::formatted(geometry::read_float_vector(r)?)),
        FieldType::VectorDouble => return Ok(T::formatted(FVector::read_doubles(r)?)),
        FieldType::VectorNetQuantize { scale } => {
            return Ok(T::formatted(geometry::read_vector_net_quantize(r, scale)?));
        }
        FieldType::VectorNetQuantizeNormal => {
            return Ok(T::formatted(geometry::read_fixed_vector_normal(r)?));
        }
        FieldType::RotationShort => return Ok(T::formatted(geometry::read_rotation(r, 16)?)),
        FieldType::RotationByte => return Ok(T::formatted(geometry::read_rotation(r, 8)?)),
        FieldType::Transform => return Ok(T::formatted(geometry::read_transform(r)?)),
        FieldType::RepMovement { rotation, location } => {
            return Ok(T::formatted(geometry::read_rep_movement(
                r, rotation, location,
            )?));
        }
        FieldType::StationaryRepMovement { location } => {
            return Ok(T::formatted(geometry::read_stationary_rep_movement(
                r, location,
            )?));
        }
        FieldType::Raw | FieldType::Skip => return Err(DecodeError::RawOrSkip),
    };
    Ok(T::scalar(value))
}

/// Render through the model type's direct writer, preserving the exact
/// `Display` bytes. Capacity hints account for spare space held by live
/// field rows, especially the very short integral vectors.
trait RenderValue {
    fn render_string(self) -> String;
}

impl RenderValue for FTextTree {
    fn render_string(self) -> String {
        self.to_json()
    }
}

impl<T: Geometry> RenderValue for T {
    fn render_string(self) -> String {
        let mut out = String::with_capacity(self.initial_capacity());
        let _ = self.write_to(&mut out);
        out
    }
}
