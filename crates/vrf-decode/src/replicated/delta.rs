#![forbid(unsafe_code)]

//! Recursive RepLayout edits. Offsets are local to the root payload, even
//! when the input is a cursor partway through an unaligned packet.

use super::{Error, Result, end, packed, value, window};
use crate::{
    MAX_ELEMENTS, MAX_FIELDS_PER_ELEMENT, MAX_RECURSION_DEPTH, MAX_TOTAL_LEAVES,
    MAX_TOTAL_PATH_BYTES,
};
use value::Kind;
use vrf_base::Cursor;
pub use vrf_data::reflection::{Layout, Resize};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Field {
    pub handle: u32,
    pub compatible_checksum: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Delta {
    pub capacity: u32,
    pub edits: Vec<Edit>,
}

impl Delta {
    pub fn resize_only(&self) -> bool {
        self.capacity != 0 && self.edits.is_empty()
    }
    pub fn leaf_counts(&self) -> (usize, usize) {
        self.edits
            .iter()
            .flat_map(|v| &v.members)
            .fold((0, 0), |(typed, opaque), m| {
                let (t, o) = match &m.value {
                    Value::Array(nested) => nested.leaf_counts(),
                    Value::Opaque => (0, 1),
                    _ => (1, 0),
                };
                (typed + t, opaque + o)
            })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub index: u32,
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub field: Field,
    pub bit_offset: u32,
    pub bit_count: u32,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Array(Delta),
    Scalar(value::Value),
    Empty,
    Opaque,
}

pub fn decode(
    raw: &[u8],
    bits: u32,
    root: Field,
    resize: Resize,
    resolve: impl FnMut(Field, u32) -> Option<(u32, Layout)>,
) -> Result<Delta> {
    read(window(raw, bits)?, root, resize, resolve)
}

pub fn read(
    r: Cursor<'_>,
    root: Field,
    resize: Resize,
    resolve: impl FnMut(Field, u32) -> Option<(u32, Layout)>,
) -> Result<Delta> {
    if root.compatible_checksum == 0 || r.remaining() > u64::from(u32::MAX) {
        return Err(Error::Scope);
    }
    let mut decoder = Decoder {
        resolve,
        fields: MAX_TOTAL_LEAVES,
        strings: MAX_TOTAL_PATH_BYTES,
    };
    decoder.array(r.remaining_span().cursor(), root, resize, 0, 0)
}

struct Decoder<F> {
    resolve: F,
    fields: usize,
    strings: usize,
}

fn next(r: &mut Cursor<'_>, lower: &mut u32) -> Result<Option<u32>> {
    let Some(key) = packed(r)?.checked_sub(1) else {
        return Ok(None);
    };
    if key < *lower {
        return Err(Error::Layout);
    }
    *lower = key + 1;
    Ok(Some(key))
}

impl<F: FnMut(Field, u32) -> Option<(u32, Layout)>> Decoder<F> {
    fn array(
        &mut self,
        mut r: Cursor<'_>,
        parent: Field,
        resize: Resize,
        base: u32,
        depth: u32,
    ) -> Result<Delta> {
        let capacity = packed(&mut r)?;
        if capacity > MAX_ELEMENTS || depth >= MAX_RECURSION_DEPTH {
            return Err(Error::Layout);
        }
        let mut edits = Vec::new();
        let mut min_index = 0;
        while let Some(index) = next(&mut r, &mut min_index)? {
            if index >= capacity {
                return Err(Error::Layout);
            }
            let mut members = Vec::new();
            let mut min_handle = 0;
            while let Some(handle) = next(&mut r, &mut min_handle)? {
                if members.len() >= MAX_FIELDS_PER_ELEMENT as usize {
                    return Err(Error::Layout);
                }
                self.fields = self.fields.checked_sub(1).ok_or(Error::Layout)?;
                let (compatible_checksum, layout) = (self.resolve)(parent, handle)
                    .filter(|v| v.0 != 0)
                    .ok_or(Error::Scope)?;
                let field = Field {
                    handle,
                    compatible_checksum,
                };
                let bit_count = packed(&mut r)?;
                let bit_offset = base + r.bit_pos() as u32;
                let span = r.sub_reader(bit_count.into())?;
                let value = self.child(span, field, layout, bit_offset, depth + 1)?;
                members.push(Member {
                    field,
                    bit_offset,
                    bit_count,
                    value,
                });
            }
            if members.is_empty() {
                return Err(Error::Layout);
            }
            edits.push(Edit { index, members });
        }
        let delta = Delta { capacity, edits };
        if delta.resize_only() && (resize != Resize::AllowDoubleZero || packed(&mut r)? != 0) {
            return Err(Error::Layout);
        }
        end(&r)?;
        Ok(delta)
    }

    fn child(
        &mut self,
        r: Cursor<'_>,
        field: Field,
        layout: Layout,
        offset: u32,
        depth: u32,
    ) -> Result<Value> {
        match layout {
            Layout::Array(resize) => self
                .array(r, field, resize, offset, depth)
                .map(Value::Array),
            Layout::Scalar(k) => {
                if matches!(
                    k,
                    Kind::String
                        | Kind::TaggedString
                        | Kind::Name
                        | Kind::AttributePath
                        | Kind::Text
                ) {
                    self.strings = self
                        .strings
                        .checked_sub(r.remaining().div_ceil(8) as usize)
                        .ok_or(Error::Layout)?;
                }
                value::read(r, k).map(Value::Scalar)
            }
            Layout::FalliblePoint if r.remaining() == 192 => match value::read(r, Kind::Vector) {
                Err(Error::Value) => Ok(Value::Opaque),
                other => other.map(Value::Scalar),
            },
            Layout::Opaque if !r.at_end() => Ok(Value::Opaque),
            Layout::Empty if r.at_end() => Ok(Value::Empty),
            _ => Err(Error::Layout),
        }
    }
}
