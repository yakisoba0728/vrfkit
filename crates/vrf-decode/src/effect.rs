#![forbid(unsafe_code)]

//! Sparse effect arguments. Direct readers use known declaration handles,
//! retaining holes and skipping extensions. The strict JSON and validation
//! paths first infer one consistent adjacent pair across the whole array.

use crate::{FVector, geometry::JsonVector};
use EffectBlobError as E;
use std::fmt::{Display, Write};
use vrf_base::{Cursor, Fault, json::Optional};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EffectBlobError {
    #[error("bit read: {0}")]
    BitIo(#[from] Fault),
    #[error("array count {count} exceeds maximum {max}")]
    ArrayCountTooLarge { count: u32, max: u32 },
    #[error("element index {index} >= declared count {count}")]
    IndexOutOfBounds { index: u32, count: u32 },
    #[error("element index {index} does not follow {previous}")]
    NonAscendingIndex { index: u32, previous: u32 },
    #[error("field payload {bits} bits exceeds remaining {remaining}")]
    PayloadTooLarge { bits: u32, remaining: u64 },
    #[error("too many fields in element ({context})")]
    TooManyFields { context: &'static str },
    #[error("declared {bits} bits but buffer holds {available}")]
    BitLengthExceedsBuffer { bits: u32, available: u64 },
    #[error("{remaining} bits left after terminator")]
    ResidualBits { remaining: u64 },
    #[error("element {index} is a non-finite float")]
    NonFiniteFloat { index: usize },
    #[error("{context}: expected a {expected}-bit payload, found {found}")]
    UnexpectedPayloadWidth {
        context: &'static str,
        expected: u32,
        found: u32,
    },
    #[error("element has {found} field(s), expected 2")]
    ElementFieldCount { found: u32 },
    #[error("field handles {first} and {second} are not adjacent")]
    NonAdjacentHandles { first: u32, second: u32 },
    #[error("handle base {found} contradicts {expected} seen earlier")]
    InconsistentHandleBase { expected: u32, found: u32 },
    #[error("field declared {declared} bits but its type read {consumed}")]
    PayloadOverread { declared: u32, consumed: u64 },
    #[error("field declared {declared} bits but its type read only {consumed}")]
    PayloadUnderread { declared: u32, consumed: u64 },
    #[error("{context} ended without its terminator")]
    MissingTerminator { context: &'static str },
    #[error("trailing terminator byte is {value}, expected 0")]
    NonZeroTerminator { value: u32 },
}

pub type Result<T> = std::result::Result<T, E>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectHandles {
    pub tag: u32,
    pub value: u32,
}

impl EffectHandles {
    pub const fn from_base(base: u32) -> Self {
        Self {
            tag: base,
            value: base.saturating_add(1),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectArrayKind {
    Float,
    Object,
    Vector,
}

impl EffectArrayKind {
    pub fn from_param_name(name: &str) -> Option<Self> {
        match name {
            "FloatValues" => Some(Self::Float),
            "ObjectValues" => Some(Self::Object),
            "VectorValues" => Some(Self::Vector),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectData<T> {
    pub tag_index: Option<u32>,
    pub value: Option<T>,
}

pub type EffectDataFloat = EffectData<f32>;
pub type EffectDataObject = EffectData<u32>;
pub type EffectDataVector = EffectData<FVector>;

fn reader(raw: &[u8], bits: u32) -> Result<Cursor<'_>> {
    Cursor::with_bit_len(raw, bits.into()).map_err(|_| E::BitLengthExceedsBuffer {
        bits,
        available: raw.len() as u64 * 8,
    })
}

fn header(r: &mut Cursor<'_>) -> Result<Option<(u32, u32)>> {
    let field = r.read_packed_field_header()?;
    if let Some((_, bits)) = field {
        let remaining = r.remaining();
        if bits > 65536 || u64::from(bits) > remaining {
            return Err(E::PayloadTooLarge { bits, remaining });
        }
    }
    Ok(field)
}

fn count(r: &mut Cursor<'_>) -> Result<u32> {
    let count = r.packed()?;
    (count <= 256)
        .then_some(count)
        .ok_or(E::ArrayCountTooLarge { count, max: 256 })
}

/// Returns the next real index. The optional second terminator must
/// occupy the entire remaining byte of the logical window.
fn index(r: &mut Cursor<'_>, capacity: u32, min: u32) -> Result<Option<u32>> {
    let Some(index) = r.packed()?.checked_sub(1) else {
        if r.remaining() == 8 {
            let value = r.packed()?;
            if value != 0 {
                return Err(E::NonZeroTerminator { value });
            }
        }
        return Ok(None);
    };
    if index >= capacity {
        return Err(E::IndexOutOfBounds {
            index,
            count: capacity,
        });
    }
    if index < min {
        return Err(E::NonAscendingIndex {
            index,
            previous: min - 1,
        });
    }
    Ok(Some(index))
}

fn finish(r: &Cursor<'_>) -> Result<()> {
    if r.at_end() {
        Ok(())
    } else {
        Err(E::ResidualBits {
            remaining: r.remaining(),
        })
    }
}

fn infer(mut r: Cursor<'_>, complete: bool) -> Result<Option<EffectHandles>> {
    let capacity = count(&mut r)?;
    let mut pair = None;
    let mut min = 0;
    let mut closed = capacity == 0;
    while !r.at_end() {
        let Some(i) = index(&mut r, capacity, min)? else {
            closed = true;
            break;
        };
        if complete {
            min = i + 1;
        }
        let mut next = |found| {
            let (h, bits) = header(&mut r)?.ok_or(E::ElementFieldCount { found })?;
            r.take(bits.into())?;
            Ok::<_, E>(h)
        };
        let first = next(0)?;
        let second = next(1)?;
        if header(&mut r)?.is_some() {
            return Err(E::ElementFieldCount { found: 3 });
        }
        if first.abs_diff(second) != 1 {
            return Err(E::NonAdjacentHandles { first, second });
        }
        let found = first.min(second);
        let expected = *pair.get_or_insert(found);
        if expected != found {
            return Err(E::InconsistentHandleBase { expected, found });
        }
    }
    if complete {
        if !closed {
            return Err(E::MissingTerminator {
                context: "effect array",
            });
        }
        finish(&r)?;
    }
    Ok(pair.map(EffectHandles::from_base))
}

pub fn scan_element_handles(raw: &[u8], bit_count: u32) -> Result<Option<EffectHandles>> {
    infer(reader(raw, bit_count)?, true)
}

trait Payload: Copy {
    const CONTEXT: &'static str;
    type Json: Display;
    fn read(r: &mut Cursor<'_>, width: u32) -> Result<Self>;
    fn json(self) -> Option<Self::Json>;
}

fn width(context: &'static str, found: u32, expected: u32) -> Result<()> {
    (found == expected)
        .then_some(())
        .ok_or(E::UnexpectedPayloadWidth {
            context,
            expected,
            found,
        })
}

impl Payload for f32 {
    const CONTEXT: &'static str = "EffectDataFloat";
    type Json = f64;
    fn read(r: &mut Cursor<'_>, bits: u32) -> Result<Self> {
        width("EffectDataFloat value", bits, 32)?;
        Ok(r.read_f32()?)
    }
    fn json(self) -> Option<f64> {
        self.is_finite().then_some(f64::from(self))
    }
}

impl Payload for u32 {
    const CONTEXT: &'static str = "EffectDataObject";
    type Json = u32;
    fn read(r: &mut Cursor<'_>, _: u32) -> Result<Self> {
        Ok(r.packed()?)
    }
    fn json(self) -> Option<u32> {
        Some(self)
    }
}

impl Payload for FVector {
    const CONTEXT: &'static str = "EffectDataVector";
    type Json = JsonVector;
    fn read(r: &mut Cursor<'_>, bits: u32) -> Result<Self> {
        width("EffectDataVector value", bits, 192)?;
        Ok(FVector::read_doubles(r)?)
    }
    fn json(self) -> Option<JsonVector> {
        self.is_finite().then_some(JsonVector(self))
    }
}

impl<T> EffectData<T> {
    const EMPTY: Self = Self {
        tag_index: None,
        value: None,
    };

    fn element(r: &mut Cursor<'_>, handles: EffectHandles) -> Result<Self>
    where
        T: Payload,
    {
        let mut row = Self::EMPTY;
        for fields in 0..=8 {
            if r.at_end() {
                return Err(E::MissingTerminator {
                    context: T::CONTEXT,
                });
            }
            let Some((h, declared)) = header(r)? else {
                return Ok(row);
            };
            if fields == 8 {
                return Err(E::TooManyFields {
                    context: T::CONTEXT,
                });
            }
            if (handles.tag == h && row.tag_index.is_some())
                || (handles.value == h && row.value.is_some())
            {
                return Err(E::NonAdjacentHandles {
                    first: h,
                    second: h,
                });
            }
            let start = r.bit_pos();
            if h == handles.tag {
                row.tag_index = Some(r.packed()?);
            } else if h == handles.value {
                row.value = Some(T::read(r, declared)?);
            } else {
                r.take(declared.into())?;
            }
            let consumed = r.bit_pos() - start;
            match consumed.cmp(&u64::from(declared)) {
                std::cmp::Ordering::Greater => {
                    return Err(E::PayloadOverread { declared, consumed });
                }
                std::cmp::Ordering::Less => return Err(E::PayloadUnderread { declared, consumed }),
                std::cmp::Ordering::Equal => {}
            }
        }
        unreachable!("bounded member loop")
    }

    fn walk(
        r: &mut Cursor<'_>,
        handles: EffectHandles,
        mut emit: impl FnMut(usize, Self),
    ) -> Result<()>
    where
        T: Payload,
    {
        let capacity = count(r)?;
        let mut min = 0;
        let mut closed = capacity == 0;
        while !r.at_end() {
            let Some(i) = index(r, capacity, min)? else {
                closed = true;
                break;
            };
            for hole in min..i {
                emit(hole as usize, Self::EMPTY);
            }
            emit(i as usize, Self::element(r, handles)?);
            min = i + 1;
        }
        if !closed {
            return Err(E::MissingTerminator {
                context: T::CONTEXT,
            });
        }
        for hole in min..capacity {
            emit(hole as usize, Self::EMPTY);
        }
        Ok(())
    }

    fn check(r: &mut Cursor<'_>, handles: EffectHandles, mut out: Option<&mut String>) -> Result<()>
    where
        T: Payload,
    {
        let mut invalid = None;
        Self::walk(r, handles, |i, item| {
            let value = item.value.and_then(T::json);
            if item.value.is_some() && value.is_none() {
                invalid.get_or_insert(i);
                out = None;
            }
            if let Some(s) = out.as_deref_mut() {
                if i != 0 {
                    s.push(',');
                }
                let _ = write!(
                    s,
                    "{{\"tag\":{},\"value\":{}}}",
                    Optional(item.tag_index),
                    Optional(value)
                );
            }
        })?;
        if let Some(index) = invalid {
            return Err(E::NonFiniteFloat { index });
        }
        finish(r)
    }
}

macro_rules! reader_pair {
    ($plain:ident,$at:ident,$data:ty,$h:literal) => {
        pub fn $plain(input: &mut Cursor<'_>) -> Result<Vec<$data>> {
            $at(input, EffectHandles::from_base($h))
        }
        pub fn $at(input: &mut Cursor<'_>, handles: EffectHandles) -> Result<Vec<$data>> {
            let mut values = Vec::new();
            <$data>::walk(input, handles, |_, v| values.push(v))?;
            Ok(values)
        }
    };
}

reader_pair!(
    decode_effect_floats,
    decode_effect_floats_at,
    EffectDataFloat,
    7
);
reader_pair!(
    decode_effect_objects,
    decode_effect_objects_at,
    EffectDataObject,
    15
);
reader_pair!(
    decode_effect_vectors,
    decode_effect_vectors_at,
    EffectDataVector,
    11
);

fn project(kind: EffectArrayKind, mut r: Cursor<'_>, out: Option<&mut String>) -> Result<()> {
    let pair = infer(r.clone(), false)?.unwrap_or(EffectHandles::from_base(0));
    match kind {
        EffectArrayKind::Float => EffectDataFloat::check(&mut r, pair, out),
        EffectArrayKind::Object => EffectDataObject::check(&mut r, pair, out),
        EffectArrayKind::Vector => EffectDataVector::check(&mut r, pair, out),
    }
}

pub fn validate_effect_blob_reader(kind: EffectArrayKind, r: Cursor<'_>) -> Result<()> {
    project(kind, r, None)
}

pub fn decode_effect_blob_json(
    kind: EffectArrayKind,
    raw: &[u8],
    bit_count: u32,
) -> Result<String> {
    decode_effect_blob_json_with_buffer(kind, raw, bit_count, String::with_capacity)
}

/// Format an effect array into a reusable string. The callback receives
/// a size hint independent of the wire count. Existing content is discarded.
pub fn decode_effect_blob_json_with_buffer(
    kind: EffectArrayKind,
    raw: &[u8],
    bit_count: u32,
    take: impl FnOnce(usize) -> String,
) -> Result<String> {
    let input = reader(raw, bit_count)?;
    let mut text = take(match kind {
        EffectArrayKind::Vector => 96,
        EffectArrayKind::Float | EffectArrayKind::Object => 48,
    });
    text.clear();
    text.push('[');
    project(kind, input, Some(&mut text))?;
    text.push(']');
    Ok(text)
}
