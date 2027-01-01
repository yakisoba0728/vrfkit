#![forbid(unsafe_code)]

//! Measured enum declarations preserve both the unsigned wire value
//! and whether that value belongs to the empirical code set.

pub use vrf_data::{
    Scope,
    enums::{Signature, particle_time_dilation, particle_variant, signature},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Code {
    pub signature: &'static Signature,
    pub value: u8,
}
impl Code {
    pub fn observed(self) -> bool {
        self.signature.observed(self.value)
    }
}

use crate::wire::{Packet, reflection::live};
use crate::{BuildId, Catalog, MAX_ELEMENTS, MAX_FIELDS_PER_ELEMENT, MAX_TOTAL_LEAVES, strict};
use smallvec::SmallVec;
use vrf_base::{Cursor, Fault};
use vrf_data::{
    DeclarationKey, DeclarationKind,
    enums::{self, Projection},
};
use vrf_records::{FieldDeclaration, FieldRecord, NetFieldExportGroup, PacketSchema};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Element {
    pub array_handle: u32,
    pub index: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    path: SmallVec<[Element; 5]>,
    pub handle: u32,
    pub code: Code,
}

impl Member {
    pub fn path(&self) -> &[Element] {
        &self.path
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Update {
    Direct(Code),
    Array(Vec<Member>),
}

impl Update {
    pub fn codes(&self) -> impl Iterator<Item = Code> + '_ {
        let (one, many) = match self {
            Self::Direct(v) => (Some(*v), &[][..]),
            Self::Array(v) => (None, v.as_slice()),
        };
        one.into_iter().chain(many.iter().map(|m| m.code))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("no recognized checksum for the expected enum or array")]
    Unmatched,
    #[error("unmeasured enum owner, slot or stream")]
    Scope,
    #[error("missing or inconsistent live enum declaration")]
    Declaration,
    #[error("invalid enum width, padding or typed overlay")]
    Value,
    #[error("invalid enum array framing or unconsumed bits")]
    Framing,
    #[error("enum array exceeds the structural limits")]
    Limit,
}
impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Self::Framing
    }
}
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Coverage {
    pub accepted: u64,
    pub refused: u64,
    pub unmatched: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Decoder(BuildId);

impl From<BuildId> for Decoder {
    fn from(id: BuildId) -> Self {
        Self(id)
    }
}

impl Decoder {
    pub fn for_branch(branch: &str) -> Option<Self> {
        BuildId::for_branch(branch).map(Self)
    }
    pub fn ability_statistic(self) -> &'static Signature {
        self.0.ability_statistic()
    }

    pub fn decode(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<Update>> {
        let crc = row.compatible_checksum?;
        if signature(crc).is_none() && self.0.enum_root(crc).is_none() {
            return None;
        }
        Some(self.project(schema, row, scope, crc))
    }

    fn project(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        crc: u32,
    ) -> Result<Update> {
        let field = schema.declaration(row).ok_or(Error::Declaration)?;
        if signature(crc).is_some_and(|s| !s.nested && !s.accepts(field.name)) {
            return Err(Error::Declaration);
        }
        let catalog = Catalog::new(self.0, scope);
        let shape = projection(catalog, schema, row, field, crc).ok_or(Error::Scope)?;
        match shape {
            Projection::Direct(signature) => {
                let value = crate::wire::code(row, signature.width).ok_or(Error::Value)?;
                Ok(Update::Direct(Code { signature, value }))
            }
            Projection::Array(_) => {
                let group = schema.group(field.group_path).ok_or(Error::Declaration)?;
                let bytes = row.raw_bits.as_deref().ok_or(Error::Framing)?;
                let input = strict::window(bytes, row.bit_count, Error::Framing)?;
                let mut reader = Array {
                    catalog,
                    group,
                    path: SmallVec::new(),
                    values: Vec::new(),
                    budget: MAX_TOTAL_LEAVES,
                };
                reader.visit(input, crc, field.handle)?;
                Ok(Update::Array(reader.values))
            }
        }
    }

    fn expected(self, schema: PacketSchema<'_>, row: &FieldRecord, scope: Scope) -> bool {
        let Some(text) = row.field_name.as_deref() else {
            return false;
        };
        let label = text.split_once('.').map_or(text, |v| v.1);
        let mut ids = enums::candidates(label);
        if ids.len() == 0 {
            return false;
        }
        let Some(field) = schema.named_declaration(row, None) else {
            return false;
        };
        field.name == label
            && ids.any(|crc| {
                projection(Catalog::new(self.0, scope), schema, row, field, crc).is_some()
            })
    }

    pub fn observations(
        self,
        packet: Packet<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<Update>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| self.decode(packet.schema, row, scope).map(|v| (i, v)))
    }

    pub fn candidates(
        self,
        packet: Packet<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<Update>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| {
                let result = self.decode(packet.schema, row, scope).or_else(|| {
                    self.expected(packet.schema, row, scope)
                        .then_some(Err(Error::Unmatched))
                })?;
                Some((i, result))
            })
    }

    pub fn coverage(self, packet: Packet<'_>, scope: Scope) -> Coverage {
        self.candidates(packet, scope)
            .fold(Coverage::default(), |mut counters, (_, item)| {
                match item {
                    Ok(_) => counters.accepted += 1,
                    Err(Error::Unmatched) => counters.unmatched += 1,
                    Err(_) => counters.refused += 1,
                }
                counters
            })
    }
}

fn projection(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    field: FieldDeclaration<'_>,
    crc: u32,
) -> Option<Projection> {
    let live = live(schema, row, field, crc)?;
    let counter = if matches!(crc, 2280432031 | 3401222917) {
        let h = row.handle.checked_add(1)?;
        let (name, crc) = schema.field(&row.group_path, h)?;
        DeclarationKey::new(&row.group_path, name, h, crc, DeclarationKind::Property)
    } else {
        None
    };
    catalog.enum_projection(live, counter)
}

struct Array<'a> {
    catalog: Catalog,
    group: &'a NetFieldExportGroup,
    path: SmallVec<[Element; 5]>,
    values: Vec<Member>,
    budget: usize,
}

impl Array<'_> {
    fn visit(&mut self, mut r: Cursor<'_>, crc: u32, slot: u32) -> Result<()> {
        let capacity = strict::packed(&mut r, Error::Framing)?;
        if capacity > MAX_ELEMENTS || self.path.len() >= 5 {
            return Err(Error::Limit);
        }
        let mut min = 0;
        while let Some(index) = strict::packed(&mut r, Error::Framing)?.checked_sub(1) {
            if index < min || index >= capacity {
                return Err(Error::Framing);
            }
            min = index + 1;
            self.path.push(Element {
                array_handle: slot,
                index,
            });
            let mut lower = 0;
            let mut count = 0;
            while let Some(handle) = strict::packed(&mut r, Error::Framing)?.checked_sub(1) {
                if count == MAX_FIELDS_PER_ELEMENT {
                    return Err(Error::Limit);
                }
                self.budget = self.budget.checked_sub(1).ok_or(Error::Limit)?;
                count += 1;
                let bits = strict::packed(&mut r, Error::Framing)?;
                if handle < lower || bits == 0 {
                    return Err(Error::Framing);
                }
                lower = handle + 1;
                self.member(r.sub_reader(bits.into())?, crc, slot, handle)?;
            }
            self.path.pop();
        }
        if capacity != 0 && min == 0 && (!self.catalog.enum_resize(crc) || r.read_u8()? != 0) {
            return Err(Error::Framing);
        }
        r.at_end().then_some(()).ok_or(Error::Framing)
    }

    fn member(&mut self, mut r: Cursor<'_>, parent: u32, slot: u32, handle: u32) -> Result<()> {
        let field = self.group.get_field(handle).ok_or(Error::Declaration)?;
        let crc = field.compatible_checksum;
        let expected = self.catalog.build.enum_member(parent, slot, handle);
        if expected.is_some_and(|n| n != crc) {
            return Err(Error::Declaration);
        }
        if let Some(signature) = signature(crc) {
            if expected != Some(crc) || !signature.nested || !signature.accepts(&field.name) {
                return Err(Error::Declaration);
            }
            if r.remaining() != u64::from(signature.width) {
                return Err(Error::Value);
            }
            let value = r.read_bits(signature.width.into())? as u8;
            self.values.push(Member {
                path: self.path.clone(),
                handle,
                code: Code { signature, value },
            });
        } else if enums::container(crc).is_some() {
            if expected != Some(crc) || !enums::container_matches(crc, &field.name) {
                return Err(Error::Declaration);
            }
            self.visit(r, crc, handle)?;
        }
        Ok(())
    }
}
