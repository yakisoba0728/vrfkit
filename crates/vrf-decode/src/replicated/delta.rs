//! Bounded sparse updates with packet-local declarations.
//!
//! Use this reader when the parent slot moves between builds or the caller
//! needs the tree, including resizes and the exact source range of each
//! member. The caller supplies the declaration of each transmitted child.
//! A missing declaration refuses the entire update. An explicitly opaque
//! member retains its range without inferring a type from the payload.

use super::{Error, Result, packed, value};
use crate::wire;
use crate::{MAX_ELEMENTS, MAX_FIELDS_PER_ELEMENT, MAX_RECURSION_DEPTH, MAX_TOTAL_LEAVES};
use vrf_bitio::BitReader;

/// A live, zero-based field in the enclosing declaration group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub handle: u32,
    pub compatible_checksum: u32,
}

/// The special form has positive capacity and two zero octets after
/// the count. A clear always consists of the count and one terminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resize {
    RequireEdits,
    AllowDoubleZero,
}

/// Layout selected by the caller after checking the parent and child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Array(Resize),
    Scalar(value::Kind),
    /// A declaration with an explicit zero-bit write.
    Empty,
    /// A declared, nonempty payload with no supported interpretation.
    Opaque,
    /// A three-double point whose source can contain non-finite components.
    /// Keep such points opaque instead of returning invalid coordinates.
    FalliblePoint,
}

/// A sparse replacement of the array capacity and zero or more edits.
/// Omitted indices and members are absent from this delta.
#[derive(Debug, Clone, PartialEq)]
pub struct Delta {
    pub capacity: u32,
    pub edits: Vec<Edit>,
}

impl Delta {
    /// Positive capacity with no written elements, including the second zero.
    #[must_use]
    pub fn resize_only(&self) -> bool {
        self.capacity != 0 && self.edits.is_empty()
    }

    /// Count terminal windows recursively, distinguishing typed values
    /// (including explicit empty writes) from preserved opaque ranges.
    #[must_use]
    pub fn leaf_counts(&self) -> (usize, usize) {
        let mut typed = 0;
        let mut opaque = 0;
        for member in self.edits.iter().flat_map(|e| &e.members) {
            match &member.value {
                Value::Array(child) => {
                    let (t, o) = child.leaf_counts();
                    typed += t;
                    opaque += o;
                }
                Value::Opaque => opaque += 1,
                _ => typed += 1,
            }
        }
        (typed, opaque)
    }
}

/// The index is zero-based. Each edit contains at least one write.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub index: u32,
    pub members: Vec<Member>,
}

/// The offset is measured in bits from the start of the original array
/// window, including for nested writes. It points past the field header.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub field: Field,
    pub bit_offset: u32,
    pub bit_count: u32,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Array(Delta),
    Scalar(value::Value),
    Empty,
    Opaque,
}

/// Walk a complete array window. The resolver takes the immediate parent
/// and the child's absolute, zero-based handle in the same group. It must
/// return the child's actual compatible checksum and verified layout.
pub fn decode(
    raw: &[u8],
    bits: u32,
    root: Field,
    resize: Resize,
    resolve: impl FnMut(Field, u32) -> Option<(u32, Layout)>,
) -> Result<Delta> {
    read(
        wire::window(raw, bits, Error::Window)?,
        root,
        resize,
        resolve,
    )
}

/// As [decode], starting at the current cursor of a bounded subreader.
pub fn read(
    mut reader: BitReader<'_>,
    root: Field,
    resize: Resize,
    resolve: impl FnMut(Field, u32) -> Option<(u32, Layout)>,
) -> Result<Delta> {
    if root.compatible_checksum == 0 || reader.bits_remaining() > u64::from(u32::MAX) {
        return Err(Error::Scope);
    }
    let window = reader.sub_reader(reader.bits_remaining())?;
    Walk {
        resolve,
        remaining: MAX_TOTAL_LEAVES,
        text_bytes: crate::MAX_TOTAL_PATH_BYTES,
    }
    .array(window, root, resize, 0, 0)
}

struct Walk<F> {
    resolve: F,
    remaining: usize,
    text_bytes: usize,
}

impl<F: FnMut(Field, u32) -> Option<(u32, Layout)>> Walk<F> {
    fn array(
        &mut self,
        mut r: BitReader<'_>,
        parent: Field,
        resize: Resize,
        offset: u32,
        depth: u32,
    ) -> Result<Delta> {
        let capacity = packed(&mut r)?;
        if depth >= MAX_RECURSION_DEPTH || capacity > MAX_ELEMENTS {
            return Err(Error::Layout);
        }
        let mut last = 0;
        let mut edits = Vec::new();
        loop {
            let index = packed(&mut r)?;
            if index == 0 {
                break;
            }
            if index > capacity || index <= last {
                return Err(Error::Layout);
            }
            last = index;
            let mut previous = 0;
            let mut members = Vec::new();
            loop {
                let key = packed(&mut r)?;
                if key == 0 {
                    break;
                }
                if key <= previous || members.len() >= MAX_FIELDS_PER_ELEMENT as usize {
                    return Err(Error::Layout);
                }
                previous = key;
                // Charge nested windows too, even if the child only clears.
                self.remaining = self.remaining.checked_sub(1).ok_or(Error::Layout)?;
                let handle = key - 1;
                let (compatible_checksum, layout) = (self.resolve)(parent, handle)
                    .filter(|(crc, _)| *crc != 0)
                    .ok_or(Error::Scope)?;
                let field = Field {
                    handle,
                    compatible_checksum,
                };
                let bit_count = packed(&mut r)?;
                // Every level is bounded by a subreader of the u32-sized root.
                let bit_offset = offset + r.position() as u32;
                let window = r.sub_reader(bit_count.into())?;
                let value = match layout {
                    Layout::Array(policy) => {
                        Value::Array(self.array(window, field, policy, bit_offset, depth + 1)?)
                    }
                    Layout::Scalar(kind) => {
                        if matches!(
                            kind,
                            value::Kind::String
                                | value::Kind::TaggedString
                                | value::Kind::Name
                                | value::Kind::AttributePath
                                | value::Kind::Text
                        ) {
                            self.text_bytes = self
                                .text_bytes
                                .checked_sub((bit_count as usize).div_ceil(8))
                                .ok_or(Error::Layout)?;
                        }
                        Value::Scalar(value::read(window, kind)?)
                    }
                    Layout::FalliblePoint if bit_count == 192 => {
                        match value::read(window, value::Kind::Vector) {
                            Ok(point) => Value::Scalar(point),
                            Err(Error::Value) => Value::Opaque,
                            Err(e) => return Err(e),
                        }
                    }
                    Layout::Opaque if bit_count != 0 => Value::Opaque,
                    Layout::Empty if bit_count == 0 => Value::Empty,
                    _ => return Err(Error::Layout),
                };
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
            edits.push(Edit {
                index: index - 1,
                members,
            });
        }
        if capacity > 0
            && edits.is_empty()
            && (resize != Resize::AllowDoubleZero || packed(&mut r)? != 0)
        {
            return Err(Error::Layout);
        }
        if !r.at_end() {
            return Err(Error::Window);
        }
        Ok(Delta { capacity, edits })
    }
}
