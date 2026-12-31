//! Field declarations and GUIDs for both frame updates and saved snapshots.
//! The two encodings deliberately differ. A checkpoint includes every slot.
#![forbid(unsafe_code)]

use crate::{BitBuf, BitWrite, add_fstring, add_i32, add_int_packed, add_u32, count};
use std::collections::BTreeMap;

/// FName has a one-bit tag inside a packet and a one-byte tag in an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Name {
    Text(String, i32),
    Index(u32),
}

impl Name {
    pub fn text(label: &str) -> Self {
        Self::Text(label.to_owned(), 0)
    }

    fn archive(&self, out: &mut Vec<u8>) {
        match self {
            Self::Text(label, number) => {
                out.push(0);
                add_fstring(out, label);
                add_i32(out, *number);
            }
            Self::Index(id) => {
                out.push(1);
                add_int_packed(out, *id);
            }
        }
    }

    pub fn write_bits(&self, out: &mut BitBuf) {
        match self {
            Self::Text(label, number) => {
                out.bit(false).fstring(label).i32(*number);
            }
            Self::Index(id) => {
                out.bit(true).int_packed(*id);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportField {
    pub handle: u32,
    pub checksum: u32,
    pub name: Name,
}

impl ExportField {
    pub fn new(handle: u32, name: &str, checksum: u32) -> Self {
        Self {
            handle,
            name: Name::text(name),
            checksum,
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.push(1);
        add_int_packed(out, self.handle);
        add_u32(out, self.checksum);
        self.name.archive(out);
    }
}

/// One incremental export command. A declaration may carry its first field.
pub fn export_command(
    index: u32,
    declaration: Option<(&str, u32)>,
    field: Option<&ExportField>,
) -> Vec<u8> {
    let mut out = Vec::new();
    add_int_packed(&mut out, index);
    add_int_packed(&mut out, u32::from(declaration.is_some()));
    if let Some((path, slots)) = declaration {
        add_fstring(&mut out, path);
        add_int_packed(&mut out, slots);
    }
    if let Some(field) = field {
        field.write(&mut out);
    } else {
        out.push(0);
    }
    out
}

pub fn declare_export_group(index: u32, path: &str, slots: u32) -> Vec<u8> {
    export_command(index, Some((path, slots)), None)
}

pub fn export_field(index: u32, handle: u32, name: &str) -> Vec<u8> {
    export_field_with_checksum(index, handle, name, 0)
}

pub fn export_field_with_checksum(index: u32, handle: u32, name: &str, checksum: u32) -> Vec<u8> {
    export_command(index, None, Some(&ExportField::new(handle, name, checksum)))
}

/// A sparse export group. The key is the physical slot in a saved table.
/// Explicit fields permit testing mismatched handles as well as holes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub index: u32,
    pub path: String,
    pub slots: u32,
    pub fields: BTreeMap<u32, ExportField>,
}

impl Group {
    pub fn new(index: u32, path: impl Into<String>, slots: u32) -> Self {
        Self {
            index,
            path: path.into(),
            slots,
            fields: BTreeMap::new(),
        }
    }

    pub fn cache(index: u32, class: &str, slots: u32) -> Self {
        Self::new(index, format!("{class}_ClassNetCache"), slots)
    }

    pub fn field(mut self, handle: u32, name: &str, checksum: u32) -> Self {
        assert!(handle < self.slots, "field outside declared group");
        self.fields
            .insert(handle, ExportField::new(handle, name, checksum));
        self
    }

    /// The declaration followed by one incremental command per occupied slot.
    pub fn commands(&self) -> Vec<Vec<u8>> {
        let mut out = vec![declare_export_group(self.index, &self.path, self.slots)];
        out.extend(
            self.fields
                .values()
                .map(|f| export_command(self.index, None, Some(f))),
        );
        out
    }

    fn snapshot(&self, out: &mut Vec<u8>) {
        add_fstring(out, &self.path);
        add_int_packed(out, self.index);
        add_int_packed(out, self.slots);
        let mut next = 0;
        for (&slot, field) in &self.fields {
            assert!(slot < self.slots);
            out.extend(std::iter::repeat_n(0, (slot - next) as usize));
            field.write(out);
            next = slot + 1;
        }
        out.extend(std::iter::repeat_n(0, (self.slots - next) as usize));
    }
}

/// Indices in this table refer to preceding literal paths in this checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuidPath {
    Literal(String),
    Index(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guid {
    pub id: u32,
    pub outer: u32,
    pub path: GuidPath,
    /// Checkpoint-only flags. Frame and package-map exports use their own flags.
    pub flags: u8,
}

impl Guid {
    pub fn new(id: u32, outer: u32, path: impl Into<String>) -> Self {
        Self {
            id,
            outer,
            path: GuidPath::Literal(path.into()),
            flags: 0,
        }
    }

    pub fn indexed(id: u32, outer: u32, index: u32) -> Self {
        Self {
            id,
            outer,
            path: GuidPath::Index(index),
            flags: 0,
        }
    }

    /// Byte-aligned InternalLoadObject for frame and package-map exports.
    /// A nonzero outer is a reference to another entry.
    pub fn export(&self, checksum: Option<u32>) -> Vec<u8> {
        self.export_nested(checksum, None)
    }

    /// Supply the outer object's entire encoded export inline, including its
    /// GUID. None emits the short reference to self.outer. Passing raw bytes
    /// permits malformed outer chains without any recursive data structure.
    pub fn export_nested(&self, checksum: Option<u32>, outer: Option<&[u8]>) -> Vec<u8> {
        let GuidPath::Literal(path) = &self.path else {
            panic!("indexed paths are only defined inside checkpoint tables")
        };
        let mut out = Vec::new();
        add_int_packed(&mut out, self.id);
        if self.id == 0 {
            return out;
        }
        out.push(if checksum.is_some() { 5 } else { 1 });
        if let Some(inline) = outer {
            out.extend_from_slice(inline);
        } else {
            add_int_packed(&mut out, self.outer);
            if self.outer != 0 {
                out.push(0);
            }
        }
        add_fstring(&mut out, path);
        if let Some(value) = checksum {
            add_u32(&mut out, value);
        }
        out
    }

    fn snapshot(&self, out: &mut Vec<u8>) {
        add_int_packed(out, self.id);
        add_int_packed(out, self.outer);
        match &self.path {
            GuidPath::Literal(path) => {
                out.push(1);
                add_fstring(out, path);
            }
            GuidPath::Index(index) => {
                out.push(0);
                add_int_packed(out, *index);
            }
        }
        out.push(self.flags);
    }
}

/// Independent declarations, kept in the requested physical order.
/// Use [crate::frame::Frame::schema] to put literal declarations on a main frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub guids: Vec<Guid>,
    pub groups: Vec<Group>,
}

impl Snapshot {
    /// Write a checkpoint prologue, GUIDs, sparse groups with holes and frames.
    pub fn encode(&self, frames: &[u8]) -> Vec<u8> {
        let mut out = vec![0; 16];
        add_u32(&mut out, count(self.guids.len()));
        for guid in &self.guids {
            guid.snapshot(&mut out);
        }
        add_u32(&mut out, count(self.groups.len()));
        for group in &self.groups {
            group.snapshot(&mut out);
        }
        let relative = count(out.len() - 8);
        out[..4].copy_from_slice(&relative.to_le_bytes());
        out.extend_from_slice(frames);
        out
    }
}

pub fn checkpoint_tables(frames: &[u8]) -> Vec<u8> {
    Snapshot::default().encode(frames)
}
