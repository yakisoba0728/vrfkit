//! Check sparse array sizes, zero-based wire indices, live member identities,
//! and every expanded child in order. Retain shrink-only updates. A failed
//! window contributes no partial tree or inherited fields.
use crate::{FieldRecord, gameplay::records::same_source};
use std::{collections::BTreeSet, fmt::Write};
use vrf_bitio::BitReader;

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

impl<'a> Element<'a> {
    pub fn child(&self, key: u32) -> Option<(u64, &'a FieldRecord)> {
        self.fields.iter().find_map(|&(k, ref value)| match value {
            Value::Child(i, row) if key == k => Some((*i, *row)),
            _ => None,
        })
    }

    pub fn nested(&self, key: u32) -> Option<&Patch<'a>> {
        self.fields.iter().find_map(|(k, value)| match value {
            Value::Nested(tree) if key == *k => Some(tree),
            _ => None,
        })
    }
}

/// Logical handle, projected spelling, and whether the member is an array.
pub type Member = (u32, &'static str, bool);

struct Walker<'a, F> {
    root: &'a FieldRecord,
    ordinal: u64,
    children: std::slice::Iter<'a, FieldRecord>,
    path: String,
    member: F,
    rpc: bool,
}

fn packed(reader: &mut BitReader<'_>) -> Option<u32> {
    reader.read_minimal_int_packed().ok()?
}

impl<'a, F: Fn(u32, u32) -> Option<Member>> Walker<'a, F> {
    fn read(&mut self, mut reader: BitReader<'_>, parent: u32, depth: u8) -> Option<Patch<'a>> {
        let size = packed(&mut reader)?;
        if size > 4096 || depth > 5 {
            return None;
        }
        let mut indices = BTreeSet::new();
        let mut items = Vec::new();
        while let Some(index) = packed(&mut reader)?.checked_sub(1) {
            if index >= size || !indices.insert(index) {
                return None;
            }
            let mut fields = Vec::new();
            while let Some(handle) = packed(&mut reader)?.checked_sub(1) {
                let (key, name, nested) = (self.member)(parent, handle)?;
                if fields.len() >= 128 || fields.iter().any(|(k, _)| *k == key) {
                    return None;
                }
                let bits = packed(&mut reader)?;
                let window = reader.sub_reader(u64::from(bits)).ok()?;
                let length = self.path.len();
                write!(&mut self.path, "[{index}].{name}").ok()?;
                let value = if nested {
                    Value::Nested(self.read(window, key, depth + 1)?)
                } else {
                    let row = self.children.next()?;
                    if !same_source(row, self.root)
                        || row.group_path != self.root.group_path
                        || row.time_ms != self.root.time_ms
                        || row.compatible_checksum.is_some()
                        || row.handle != if self.rpc { self.root.handle } else { handle }
                        || row.field_name.as_deref() != Some(self.path.as_str())
                        || row.bit_count != bits
                        || !window.matches_remaining(row.raw_bits.as_deref()?, u64::from(bits))
                    {
                        return None;
                    }
                    let ordinal = self.ordinal;
                    self.ordinal += 1;
                    Value::Child(ordinal, row)
                };
                self.path.truncate(length);
                fields.push((key, value));
            }
            if fields.is_empty() {
                return None;
            }
            items.push(Element { index, fields });
        }
        (reader.bits_remaining() == 0).then_some(Patch { size, items })
    }
}

pub fn decode(
    rows: &[FieldRecord],
    parent_row: u64,
    key: u32,
    rpc: bool,
    member: impl Fn(u32, u32) -> Option<Member>,
) -> Option<Patch<'_>> {
    let (root, children) = rows.split_last()?;
    let raw = root.raw_bits.as_deref()?;
    if !root.value.is_none() || !vrf_decode::is_zero_padded(raw, root.bit_count) {
        return None;
    }
    let mut walk = Walker {
        root,
        ordinal: parent_row.checked_sub(children.len() as u64)?,
        children: children.iter(),
        path: root.field_name.as_deref()?.to_owned(),
        member,
        rpc,
    };
    let reader = BitReader::with_bit_len(raw, u64::from(root.bit_count)).ok()?;
    let tree = walk.read(reader, key, 1)?;
    (walk.ordinal == parent_row).then_some(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(name: &str, handle: u32, raw: &[u8]) -> FieldRecord {
        FieldRecord {
            field_name: Some(name.into()),
            raw_bits: Some(raw.into()),
            bit_count: raw.len() as u32 * 8,
            handle,
            value: crate::FieldValue::None,
            compatible_checksum: None,
            ..crate::gameplay::tests::declaration(1, 2, 4)
        }
    }
    #[test]
    fn exact_leaf_position_value_and_parent_coordinates() {
        let root = row("Outer", 8, &[2, 2, 4, 16, 6, 0, 0]);
        let child = row("Outer[0].Leaf", 1, &[6]);
        let valid = |rows: &[FieldRecord]| {
            decode(rows, 10, 8, false, |p, h| {
                (p == 8 && h == 1).then_some((1, "Leaf", false))
            })
            .is_some()
        };
        assert!(valid(&[child.clone(), root.clone()]));
        assert!(!valid(&[root.clone()]));
        let mut later = child.clone();
        later.packet_id += 1;
        assert!(!valid(&[later, root.clone()]));
        assert!(!valid(&[row("Outer[0].Leaf", 1, &[7]), root.clone()]));
        assert!(!valid(&[row("Outer[00].Leaf", 1, &[6]), root.clone()]));
        assert!(!valid(&[child.clone(), child, root]));
    }

    #[test]
    fn reject_duplicate_empty_and_noncanonical_members() {
        for raw in [
            &[2, 2, 0, 0][..],
            &[3, 0, 0],
            &[2, 0, 0],
            &[2, 2, 4, 16, 6, 4, 16, 6, 0, 0],
        ] {
            assert!(
                decode(&[row("Root", 0, raw)], 0, 0, false, |_, _| Some((
                    1, "Leaf", false
                )))
                .is_none()
            );
        }
        assert_eq!(
            decode(&[row("Root", 0, &[0, 0])], 0, 0, false, |_, _| None)
                .unwrap()
                .size,
            0
        );
    }
}
