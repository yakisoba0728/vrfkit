#![forbid(unsafe_code)]

//! One fully-consumed scalar selected by a validated reflection row.

use super::{Error, Result, end, packed, window};
use crate::{FRotator, FTextTree, FVector, unique_net_id};
use vrf_base::Cursor;
pub use vrf_data::reflection::Kind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Name {
    Index(u32),
    Inline { text: String, number: i32 },
}

#[derive(Clone, Debug, PartialEq)]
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

fn string(r: &mut Cursor<'_>) -> Result<String> {
    let s = r.read_terminated_fstring(65536)?;
    (!s.contains('\0')).then_some(s).ok_or(Error::Value)
}

impl Name {
    fn read(r: &mut Cursor<'_>) -> Result<Self> {
        if r.read_bit()? {
            return packed(r).map(Self::Index);
        }
        let text = string(r)?;
        let number = r.read_i32()?;
        (number >= 0)
            .then_some(Self::Inline { text, number })
            .ok_or(Error::Value)
    }
}

fn attribute(r: &mut Cursor<'_>) -> Result<Value> {
    if r.read_i32()? != 1 || r.read_bit()? || !(2..=1024).contains(&r.clone().read_i32()?) {
        return Err(Error::Value);
    }
    let name = string(r)?;
    if r.read_i32()? != 0 {
        return Err(Error::Value);
    }
    let owner_net_guid = packed(r)?;
    if owner_net_guid & 1 == 0 {
        return Err(Error::Value);
    }
    Ok(Value::AttributePath {
        name,
        owner_net_guid,
    })
}

fn subject(r: &mut Cursor<'_>, unique: bool) -> Result<Value> {
    let mut storage = [0; 51];
    let (len, bits) = if unique { (51, 408) } else { (41, 328) };
    let buf = &mut storage[..len];
    r.copy_bits_to(buf, u64::from(bits))?;
    let check = if unique {
        unique_net_id::subject_bytes
    } else {
        unique_net_id::subject_string
    };
    check(buf, bits)
        .map(|_| Value::Redacted)
        .map_err(|_| Error::Value)
}

pub fn decode(raw: &[u8], bits: u32, kind: Kind) -> Result<Value> {
    read(window(raw, bits)?, kind)
}

pub fn read(mut r: Cursor<'_>, kind: Kind) -> Result<Value> {
    let decoded = match kind {
        Kind::Flag => Value::Flag(r.read_bit()?),
        Kind::Code(n @ 1..=8) => Value::Code(r.read_bits(n.into())? as u8),
        Kind::I32 => Value::I32(r.read_i32()?),
        Kind::U32 => Value::U32(r.read_u32()?),
        Kind::Word => Value::Word(r.read_u32()?.to_le_bytes()),
        Kind::I64 => Value::I64(r.read_u64()? as i64),
        Kind::U64 => Value::U64(r.read_u64()?),
        Kind::F32 => {
            let f = r.read_f32()?;
            if !f.is_finite() {
                return Err(Error::Value);
            }
            Value::F32(f)
        }
        Kind::F64 => {
            let f = r.read_f64()?;
            if !f.is_finite() {
                return Err(Error::Value);
            }
            Value::F64(f)
        }
        Kind::NetGuid => Value::NetGuid(packed(&mut r)?),
        Kind::Packed => Value::Packed(packed(&mut r)?),
        Kind::Name => Value::Name(Name::read(&mut r)?),
        Kind::AttributePath => attribute(&mut r)?,
        Kind::String | Kind::TaggedString => {
            if kind == Kind::TaggedString && !r.read_bit()? {
                return Err(Error::Value);
            }
            Value::String(string(&mut r)?)
        }
        Kind::Subject | Kind::UniqueSubject => subject(&mut r, kind == Kind::UniqueSubject)?,
        Kind::Text => Value::Text(Box::new(crate::ftext::read_tree(&mut r)?)),
        Kind::Vector | Kind::Triple | Kind::Quantized(1 | 10 | 100) => {
            let vector = match kind {
                Kind::Quantized(scale) => FVector::from(r.read_packed_vector(scale)?),
                _ => FVector::read_doubles(&mut r)?,
            };
            if !vector.is_finite() {
                return Err(Error::Value);
            }
            if kind == Kind::Triple {
                Value::Triple(vector.to_array())
            } else {
                Value::Vector(vector)
            }
        }
        Kind::Rotation => Value::Rotation(r.read_compressed_rotator(16)?.into()),
        Kind::Normal => Value::Normal(FVector::normal(&mut r)?),
        Kind::Code(_) | Kind::Quantized(_) => return Err(Error::Scope),
    };
    end(&r)?;
    Ok(decoded)
}
