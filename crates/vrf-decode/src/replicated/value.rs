//! Strict, unformatted values for declared RepLayout windows.
//!
//! A declaration selects the reader, even for types with identical widths.
//! Numbered names retain the transmitted number. References and packed
//! indices stay local to the packet's stream.

use super::{Error, Result, packed};
use crate::{FRotator, FTextTree, FVector, wire};
use vrf_bitio::BitReader;

/// Exact representation of a single declared value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    Flag,
    /// The physical width in bits, between one and eight.
    Code(u8),
    I32,
    U32,
    /// A bit pattern with no signedness, units or currency implied.
    Word,
    I64,
    U64,
    F32,
    F64,
    NetGuid,
    /// A minimally packed integer with no object identity implied.
    Packed,
    Name,
    /// One literal field-path segment and its static owner.
    AttributePath,
    String,
    /// A set bit followed by a terminated FString.
    TaggedString,
    /// Validate the subject envelope, then discard its sensitive contents.
    Subject,
    /// Validate the network subsystem and subject, then discard both.
    UniqueSubject,
    Text,
    Vector,
    /// Packed signed components, with a declaration-selected scale of 1,
    /// 10 or 100. The uncompressed fallback can contain floats or doubles.
    Quantized(u8),
    /// Three doubles whose coordinate system is unspecified.
    Triple,
    /// Short-axis compressed rotator.
    Rotation,
    /// Three 16-bit fixed-point components.
    Normal,
}

/// Wire representation of a name. Inline number zero means no suffix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Name {
    Index(u32),
    Inline { text: String, number: i32 },
}

/// The typed contents of one exact window. No object lookup or enum label
/// resolution is attempted. All floating point values are finite.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    Flag(bool),
    Code(u8),
    I32(i32),
    U32(u32),
    Word([u8; 4]),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    NetGuid(u32),
    Packed(u32),
    Name(Name),
    AttributePath { name: String, owner_net_guid: u32 },
    String(String),
    Redacted,
    Text(Box<FTextTree>),
    Vector(FVector),
    Triple([f64; 3]),
    Rotation(FRotator),
    Normal(FVector),
}

fn string(r: &mut BitReader<'_>) -> Result<String> {
    let s = r.read_terminated_fstring(64 * 1024)?;
    if s.contains('\0') {
        return Err(Error::Value);
    }
    Ok(s)
}

/// Read one complete zero-padded field. A valid prefix is insufficient.
pub fn decode(raw: &[u8], bits: u32, kind: Kind) -> Result<Value> {
    read(wire::window(raw, bits, Error::Window)?, kind)
}

/// Read an exact, potentially unaligned child window without first copying it.
pub fn read(mut r: BitReader<'_>, kind: Kind) -> Result<Value> {
    let value = match kind {
        Kind::Flag => Value::Flag(r.read_bit()?),
        Kind::Code(width @ 1..=8) => Value::Code(r.read_bits(width.into())? as u8),
        Kind::Code(_) => return Err(Error::Scope),
        Kind::I32 => Value::I32(r.read_i32()?),
        Kind::U32 => Value::U32(r.read_u32()?),
        Kind::Word => Value::Word(r.read_u32()?.to_le_bytes()),
        Kind::I64 => Value::I64(r.read_u64()? as i64),
        Kind::U64 => Value::U64(r.read_u64()?),
        Kind::F32 => {
            let n = r.read_f32()?;
            if !n.is_finite() {
                return Err(Error::Value);
            }
            Value::F32(n)
        }
        Kind::F64 => {
            let n = r.read_f64()?;
            if !n.is_finite() {
                return Err(Error::Value);
            }
            Value::F64(n)
        }
        Kind::NetGuid => Value::NetGuid(packed(&mut r)?),
        Kind::Packed => Value::Packed(packed(&mut r)?),
        Kind::Name => Value::Name(if r.read_bit()? {
            Name::Index(packed(&mut r)?)
        } else {
            let text = string(&mut r)?;
            let number = r.read_i32()?;
            if number < 0 {
                return Err(Error::Value);
            }
            Name::Inline { text, number }
        }),
        Kind::AttributePath => {
            if r.read_i32()? != 1 || r.read_bit()? {
                return Err(Error::Value);
            }
            // This path carries the same literal, unnumbered name as
            // FGameplayAttribute.AttributeName, followed by its owner.
            let count = r.clone().read_i32()?;
            if !(2..=1024).contains(&count) {
                return Err(Error::Value);
            }
            let name = string(&mut r)?;
            if r.read_i32()? != 0 {
                return Err(Error::Value);
            }
            let owner_net_guid = packed(&mut r)?;
            if owner_net_guid & 1 == 0 {
                return Err(Error::Value);
            }
            Value::AttributePath {
                name,
                owner_net_guid,
            }
        }
        Kind::String => Value::String(string(&mut r)?),
        Kind::TaggedString => {
            if !r.read_bit()? {
                return Err(Error::Value);
            }
            Value::String(string(&mut r)?)
        }
        Kind::Subject | Kind::UniqueSubject => {
            let mut bytes = [0; 51];
            if kind == Kind::Subject {
                r.copy_bits_to(&mut bytes[..41], 328)?;
                crate::unique_net_id::subject_string(&bytes[..41], 328)
            } else {
                r.copy_bits_to(&mut bytes, 408)?;
                crate::unique_net_id::subject_bytes(&bytes, 408)
            }
            .map_err(|_| Error::Value)?;
            Value::Redacted
        }
        Kind::Text => Value::Text(Box::new(crate::ftext::decode_ftext_tree_from(&mut r)?)),
        Kind::Quantized(scale @ (1 | 10 | 100)) => {
            let [x, y, z] = r.read_quantized_vector(scale.into())?;
            let v = FVector { x, y, z };
            if !v.is_finite() {
                return Err(Error::Value);
            }
            Value::Vector(v)
        }
        Kind::Quantized(_) => return Err(Error::Scope),
        Kind::Vector | Kind::Triple => {
            let v = FVector::read_doubles(&mut r)?;
            if !v.is_finite() {
                return Err(Error::Value);
            }
            if kind == Kind::Vector {
                Value::Vector(v)
            } else {
                Value::Triple(v.to_array())
            }
        }
        Kind::Rotation => {
            let [pitch, yaw, roll] = r.read_compressed_rotator(16)?;
            Value::Rotation(FRotator { pitch, yaw, roll })
        }
        Kind::Normal => Value::Normal(crate::decode::read_fixed_vector_normal(&mut r)?),
    };
    r.at_end().then_some(value).ok_or(Error::Window)
}
