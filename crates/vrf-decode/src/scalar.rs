#![forbid(unsafe_code)]

//! A successful decode fills exactly one output column. The caller owns the
//! original bit range on every path, including explicit raw and skip entries.

use crate::{FRepMovement, FRotator, FTransform, FVector, FieldType, ftext};
use std::fmt::{Display, Write};
use vrf_base::{BitSpan, Cursor, Fault, json::verbatim};
use vrf_records::FieldValue;

#[derive(Debug, Clone, PartialEq)]
pub enum DecodedValue {
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(String),
}

impl DecodedValue {
    pub fn into_columns(self) -> (Option<i64>, Option<f64>, Option<bool>, Option<String>) {
        match self {
            Self::I64(n) => (Some(n), None, None, None),
            Self::F64(n) => (None, Some(n), None, None),
            Self::Bool(v) => (None, None, Some(v), None),
            Self::Str(s) => (None, None, None, Some(s)),
        }
    }
}

impl From<DecodedValue> for FieldValue {
    fn from(value: DecodedValue) -> Self {
        match value {
            DecodedValue::I64(n) => Self::I64(n),
            DecodedValue::F64(n) => Self::F64(n),
            DecodedValue::Bool(v) => Self::Bool(v),
            DecodedValue::Str(s) => Self::Str(s),
        }
    }
}

impl From<FVector> for DecodedValue {
    fn from(v: FVector) -> Self {
        Self::Str(render::<true>(v, v.capacity(), String::with_capacity))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("bit read error: {0}")]
    BitIo(#[from] Fault),
    #[error("not fully consumed: {remaining} bits left after decode")]
    NotFullyConsumed { remaining: u64 },
    #[error("field type is Raw/Skip -- no decode attempted")]
    RawOrSkip,
    #[error("unsigned value {value} (0x{value:016X}) exceeds i64::MAX")]
    UnsignedOverflow { value: u64 },
    #[error("{context} component is not finite")]
    NonFiniteComponent { context: &'static str },
    #[error("quantized vector scale must be non-zero, got {scale}")]
    InvalidQuantizationScale { scale: u32 },
    #[error("FRepMovement is outside the measured stationary layout")]
    UnsupportedStationaryMovement,
    #[error("FName instance number must be non-negative, got {number}")]
    InvalidFNameNumber { number: i32 },
    #[error("FText history {history_type} carries no string-table key")]
    UnsupportedTextHistory { history_type: u8 },
    #[error("byte array declared {declared} bytes, exceeding the {max} configured for this field")]
    ByteArrayLengthCapExceeded { declared: u32, max: u32 },
    #[error("FText tree: {0}")]
    FTextTree(#[from] crate::FTextTreeError),
}

pub fn decode_field(
    field_type: FieldType,
    data: &[u8],
    bit_count: u32,
) -> Result<DecodedValue, DecodeError> {
    decode_span(field_type, BitSpan::with_bit_len(data, bit_count.into())?)
}

/// The span can start at any bit in the backing storage.
#[inline]
pub fn decode_span(field_type: FieldType, span: BitSpan<'_>) -> Result<DecodedValue, DecodeError> {
    read::<true>(field_type, span.cursor(), String::with_capacity)
}

#[inline]
pub fn validate_field_reader(field_type: FieldType, reader: Cursor<'_>) -> Result<(), DecodeError> {
    // These exact widths accept every bit pattern. Use the normal reader
    // for all other lengths to preserve partial-read offsets and residuals.
    use FieldType::*;
    if matches!(
        (field_type, reader.remaining()),
        (Bool, 1)
            | (Byte | EnumByte, 1..=8)
            | (EnumRemainingBits, 0..=32)
            | (Int32 | UInt32 | Float, 32)
            | (Int64 | Double, 64)
            | (Guid, 128)
            | (VectorFloat, 96)
            | (VectorDouble, 192)
            | (VectorNetQuantizeNormal, 48)
            | (Transform, 320)
    ) {
        return Ok(());
    }
    read::<false>(
        field_type,
        reader.remaining_span().cursor(),
        String::with_capacity,
    )
    .map(drop)
}

fn render<const KEEP: bool>(
    value: impl Display,
    capacity: usize,
    take: impl FnOnce(usize) -> String,
) -> String {
    if KEEP {
        let mut s = take(capacity);
        s.clear();
        write!(s, "{value}").expect("string output");
        s
    } else {
        String::new()
    }
}

pub(crate) fn name<const KEEP: bool>(
    input: &mut Cursor<'_>,
    max: i64,
) -> Result<String, DecodeError> {
    if input.read_bit()? {
        let index = input.packed()?;
        return Ok(if KEEP {
            index.to_string()
        } else {
            String::new()
        });
    }
    let mut text = string::<KEEP>(input, max)?;
    match input.read_i32()? {
        number if number < 0 => return Err(DecodeError::InvalidFNameNumber { number }),
        n if KEEP && n != 0 => write!(text, "_{}", n - 1).expect("string output"),
        _ => (),
    }
    Ok(text)
}

fn string<const KEEP: bool>(input: &mut Cursor<'_>, max: i64) -> Result<String, Fault> {
    if KEEP {
        input.read_fstring(max)
    } else {
        input.validate_fstring(max).map(|()| String::new())
    }
}

fn id<const KEEP: bool>(input: &mut Cursor<'_>) -> Result<String, Fault> {
    let prefix = input.read_u8()?;
    if !KEEP {
        input.validate_terminated_fstring(65536)?;
        input.validate_terminated_fstring(65536)?;
        return Ok(String::new());
    }
    let kind = input.read_terminated_fstring(65536)?;
    let id = input.read_terminated_fstring(65536)?;
    let mut output = String::with_capacity(34 + kind.len() + id.len());
    write!(
        output,
        r#"{{"prefix":{prefix},"type":{},"id":{}}}"#,
        verbatim(&kind),
        verbatim(&id)
    )
    .expect("string output");
    Ok(output)
}

fn bytes<const KEEP: bool>(input: &mut Cursor<'_>, max: u32) -> Result<String, DecodeError> {
    let position = input.bit_pos();
    let declared = input.packed()?;
    if declared > max {
        return Err(DecodeError::ByteArrayLengthCapExceeded { declared, max });
    }
    let width = u64::from(declared) * 8;
    if width > input.remaining() {
        return Err(Fault::InvalidLength {
            position,
            length: declared.into(),
        }
        .into());
    }
    if !KEEP {
        input.skip_bits(width)?;
        return Ok(String::new());
    }
    let mut output = String::with_capacity((declared as usize).saturating_mul(2));
    let span = input.take(width)?;
    if let Some(bytes) = span.as_bytes() {
        output.extend(vrf_base::json::hex_digits(bytes));
    } else {
        let mut bytes = span.cursor();
        for _ in 0..declared {
            output.extend(vrf_base::json::hex_digits(&[bytes.read_u8()?]));
        }
    }
    Ok(output)
}

pub(crate) fn read<const KEEP: bool>(
    ty: FieldType,
    mut r: Cursor<'_>,
    take: impl FnOnce(usize) -> String,
) -> Result<DecodedValue, DecodeError> {
    use DecodedValue as V;
    use FieldType::*;
    let value = match ty {
        Bool => V::Bool(r.read_bit()?),
        Byte | EnumByte => {
            let bits = match r.remaining() {
                n @ 1..=8 => n as u32,
                _ => 8,
            };
            V::I64(r.read_bits(bits)? as i64)
        }
        Int32 => V::I64(r.read_i32()?.into()),
        UInt32 => V::I64(r.read_u32()?.into()),
        Int64 => V::I64(r.read_i64()?),
        UInt64 => {
            let value = r.read_u64()?;
            V::I64(
                value
                    .try_into()
                    .map_err(|_| DecodeError::UnsignedOverflow { value })?,
            )
        }
        Float => V::F64(r.read_f32()?.into()),
        Double => V::F64(r.read_f64()?),
        FString => V::Str(string::<KEEP>(&mut r, 65536)?),
        FName => V::Str(name::<KEEP>(&mut r, 65536)?),
        UniqueNetIdRepl => V::Str(id::<KEEP>(&mut r)?),
        FTextTree if KEEP => V::Str(ftext::read_tree(&mut r)?.to_json()),
        FText | FTextTree => {
            let mut key = String::new();
            let history_type = ftext::validate(&mut r, KEEP.then_some(&mut key))?;
            if ty == FText && history_type != 11 {
                return Err(DecodeError::UnsupportedTextHistory { history_type });
            }
            V::Str(key)
        }
        Guid => {
            let [a, b, c, d] = [r.read_u32()?, r.read_u32()?, r.read_u32()?, r.read_u32()?];
            V::Str(if KEEP {
                format!(
                    "{a:08x}-{:04x}-{:04x}-{:04x}-{:04x}{d:08x}",
                    b >> 16,
                    b as u16,
                    c >> 16,
                    c as u16
                )
            } else {
                String::new()
            })
        }
        ObjectNetGuid | GameplayTag => V::I64(r.packed()?.into()),
        SerializedInt { max } => V::I64(r.read_uint(max)?.into()),
        EnumRemainingBits => V::I64(r.read_bits(r.remaining().min(32) as u32)? as i64),
        ByteArray { max_bytes } => V::Str(bytes::<KEEP>(&mut r, max_bytes)?),
        VectorFloat | VectorDouble | VectorNetQuantize { .. } | VectorNetQuantizeNormal => {
            let v = match ty {
                VectorFloat => FVector::floats(&mut r)?,
                VectorDouble => FVector::read_doubles(&mut r)?,
                VectorNetQuantize { scale } => FVector::packed(&mut r, scale)?,
                _ => FVector::normal(&mut r)?,
            };
            V::Str(render::<KEEP>(v, v.capacity(), take))
        }
        RotationShort | RotationByte => {
            let rot = r.read_rotator(if ty == RotationShort { 16 } else { 8 })?;
            V::Str(render::<KEEP>(FRotator::from(rot), 20, take))
        }
        Transform => V::Str(render::<KEEP>(FTransform::read(&mut r)?, 72, take)),
        RepMovement { rotation, location } => V::Str(render::<KEEP>(
            FRepMovement::read(&mut r, location, Some(rotation))?,
            280,
            take,
        )),
        StationaryRepMovement { location } => V::Str(render::<KEEP>(
            FRepMovement::read(&mut r, location, None)?,
            280,
            take,
        )),
        Raw | Skip => return Err(DecodeError::RawOrSkip),
    };
    if !r.at_end() {
        return Err(DecodeError::NotFullyConsumed {
            remaining: r.remaining(),
        });
    }
    Ok(value)
}
