#![forbid(unsafe_code)]

//! Bounded decoder for nested review arrays. Every leaf corresponds to one
//! projected field, in order, and all bits must agree with the parent.
use crate::RecordProvenance;
use std::fmt::Write;
use vrf_base::Cursor;
use vrf_records::FieldRecord;

pub struct Patch<'a> {
    pub size: u32,
    pub items: Vec<Element<'a>>,
}
pub struct Element<'a> {
    pub index: u32,
    pub fields: Vec<(u32, Value<'a>)>,
}
pub enum Value<'a> {
    Child(u64, &'a FieldRecord),
    Nested(Patch<'a>),
}
pub type Member = (u32, &'static str, bool);

impl<'a> Element<'a> {
    fn at(&self, key: u32) -> Option<&Value<'a>> {
        Some(&self.fields.iter().find(|(id, _)| *id == key)?.1)
    }
    pub fn child(&self, key: u32) -> Option<(u64, &'a FieldRecord)> {
        match self.at(key)? {
            Value::Child(i, f) => Some((*i, *f)),
            _ => None,
        }
    }
    pub fn nested(&self, key: u32) -> Option<&Patch<'a>> {
        match self.at(key)? {
            Value::Nested(p) => Some(p),
            _ => None,
        }
    }
}

fn packed(input: &mut Cursor<'_>) -> Option<u32> {
    input.read_minimal_int_packed().ok()?
}

struct Expansion<'a, F> {
    resolve: F,
    root: &'a FieldRecord,
    rows: std::slice::Iter<'a, FieldRecord>,
    index: u64,
    path: String,
    rpc: bool,
}
impl<'a, F: Fn(u32, u32) -> Option<Member>> Expansion<'a, F> {
    fn array(&mut self, mut input: Cursor<'a>, parent: u32, level: u8) -> Option<Patch<'a>> {
        let size = packed(&mut input)?;
        if level > 5 || size > 4096 {
            return None;
        }
        let mut seen = vec![false; size as usize];
        let mut items = Vec::new();
        loop {
            let token = packed(&mut input)?;
            if token == 0 {
                break;
            }
            let index = token - 1;
            if std::mem::replace(seen.get_mut(index as usize)?, true) {
                return None;
            }
            let mut fields = Vec::new();
            loop {
                let code = packed(&mut input)?;
                if code == 0 {
                    break;
                }
                let handle = code - 1;
                let (key, name, nested) = (self.resolve)(parent, handle)?;
                if fields.len() >= 128 || fields.iter().any(|&(id, _)| id == key) {
                    return None;
                }
                let length = packed(&mut input)?;
                let child = input.sub_reader(length.into()).ok()?;
                let mark = self.path.len();
                write!(self.path, "[{index}].{name}").ok()?;
                let value = if nested {
                    Value::Nested(self.array(child, key, level + 1)?)
                } else {
                    self.leaf(handle, child)?
                };
                self.path.truncate(mark);
                fields.push((key, value));
            }
            if fields.is_empty() {
                return None;
            }
            items.push(Element { index, fields })
        }
        input.at_end().then_some(Patch { size, items })
    }
    fn leaf(&mut self, h: u32, bits: Cursor<'_>) -> Option<Value<'a>> {
        let row = self.rows.next()?;
        let expected = if self.rpc { self.root.handle } else { h };
        if row.handle != expected
            || row.compatible_checksum.is_some()
            || row.group_path != self.root.group_path
            || RecordProvenance::of(row) != RecordProvenance::of(self.root)
            || row.field_name.as_deref() != Some(self.path.as_str())
            || !bits.matches_remaining(row.raw_bits.as_deref()?, u64::from(row.bit_count))
        {
            return None;
        }
        let ordinal = self.index;
        self.index += 1;
        Some(Value::Child(ordinal, row))
    }
}

pub fn decode(
    rows: &[FieldRecord],
    parent_row: u64,
    key: u32,
    rpc: bool,
    resolve: impl Fn(u32, u32) -> Option<Member>,
) -> Option<Patch<'_>> {
    let (root, children) = rows.split_last()?;
    let raw = root.raw_bits.as_deref()?;
    if !root.value.is_none() || !vrf_decode::is_zero_padded(raw, root.bit_count) {
        return None;
    }
    let bits = Cursor::with_bit_len(raw, u64::from(root.bit_count)).ok()?;
    let mut stream = Expansion {
        resolve,
        root,
        rows: children.iter(),
        rpc,
        index: parent_row.checked_sub(children.len() as u64)?,
        path: root.field_name.as_deref()?.to_owned(),
    };
    let updates = stream.array(bits, key, 1)?;
    stream.rows.next().is_none().then_some(updates)
}
