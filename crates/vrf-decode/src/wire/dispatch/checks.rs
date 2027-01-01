#![forbid(unsafe_code)]

//! Bind the family's live receiver once. Required declarations apply to every
//! value in the selected layout. Watch declarations apply only to members or
//! alternatives that the payload actually carries.

use crate::Catalog;
use crate::wire::{ArrayError, Error, Route, same_source};
use vrf_base::Cursor;
use vrf_data::{
    DeclarationKey as Key, DeclarationKind as Kind,
    routes::{Admission, Group, Requirement},
};
use vrf_records::{FieldRecord, PacketSchema};

pub(in crate::wire) type Result<T> = std::result::Result<T, Error>;

pub(in crate::wire) fn require(yes: bool) -> Result<()> {
    yes.then_some(()).ok_or(Error::Declaration)
}

pub(in crate::wire) fn raw(row: &FieldRecord) -> Result<&[u8]> {
    row.raw_bits
        .as_deref()
        .ok_or(Error::Array(ArrayError::Window))
}

pub(in crate::wire) fn component<'a>(
    schema: PacketSchema<'a>,
    row: &FieldRecord,
) -> Option<&'a str> {
    let object = row.object_net_guid?;
    let actor = row.actor_net_guid;
    let (name, parent) = schema.guid(object)?;
    (actor != 0
        && object != 0
        && actor != object
        && (actor ^ object) & 1 == 0
        && parent == Some(actor))
    .then_some(name)
}

pub(in crate::wire) fn class_package(schema: PacketSchema<'_>, id: u32) -> Option<&str> {
    let (name, Some(parent)) = schema.guid(id)? else {
        return None;
    };
    let stem = name.strip_suffix("_C")?;
    let (path, None) = schema.guid(parent)? else {
        return None;
    };
    (!stem.is_empty()
        && parent & 1 == 1
        && path.starts_with("/Game/")
        && path.rsplit('/').next()?.eq_ignore_ascii_case(stem))
    .then_some(path)
}

pub(in crate::wire) fn tag(schema: PacketSchema<'_>, index: u32) -> Result<&str> {
    let (name, crc) = schema
        .field("NetworkGameplayTagNodeIndex", index)
        .ok_or(Error::Declaration)?;
    require(crc == 0)?;
    Ok(name)
}

pub(in crate::wire) fn arguments<'a>(
    mut payload: Cursor<'_>,
    args: impl IntoIterator<Item = (u32, &'a FieldRecord)>,
) -> bool {
    if payload.read_bit() != Ok(false) {
        return false;
    }
    for (slot, row) in args {
        let Some(raw) = row.raw_bits.as_deref() else {
            return false;
        };
        if payload.read_minimal_int_packed() != Ok(slot.checked_add(1))
            || payload.read_minimal_int_packed() != Ok(Some(row.bit_count))
            || !payload
                .sub_reader(row.bit_count.into())
                .is_ok_and(|r| r.matches_remaining(raw, row.bit_count.into()))
        {
            return false;
        }
    }
    payload.read_u8() == Ok(0) && payload.at_end()
}

#[derive(Clone, Copy)]
pub(in crate::wire) struct Proof<'a> {
    pub catalog: Catalog,
    pub schema: PacketSchema<'a>,
    pub route: Route,
    pub root: &'static Requirement,
    pub spec: &'static Admission,
    pub receiver: &'a str,
}

impl<'a> Proof<'a> {
    pub fn property(
        catalog: Catalog,
        schema: PacketSchema<'a>,
        route: Route,
        row: &'a FieldRecord,
    ) -> Result<Self> {
        let proof = Self::bind(
            catalog,
            schema,
            route,
            &row.group_path,
            row.handle,
            Kind::Property,
        )?;
        require(
            row.field_name.as_deref() == Some(proof.root.name)
                && row.compatible_checksum == Some(proof.root.crc),
        )?;
        Ok(proof)
    }

    pub fn function(
        catalog: Catalog,
        schema: PacketSchema<'a>,
        route: Route,
        first: &'a FieldRecord,
    ) -> Result<Self> {
        Self::bind(
            catalog,
            schema,
            route,
            &first.group_path,
            first.handle,
            Kind::Function,
        )
    }

    fn bind(
        catalog: Catalog,
        schema: PacketSchema<'a>,
        route: Route,
        receiver: &'a str,
        slot: u32,
        kind: Kind,
    ) -> Result<Self> {
        let spec = catalog.route(route);
        if !spec.enabled {
            return Err(Error::Unmeasured);
        }
        let root = spec
            .required
            .iter()
            .find(|r| r.kind == kind && r.handle == slot && r.group.matches(receiver))
            .ok_or(Error::Declaration)?;
        let plan = Self {
            catalog,
            schema,
            route,
            root,
            spec,
            receiver,
        };
        require(spec.groups.iter().all(|g| {
            let group = schema.group(g.path);
            g.matches(group.map(|v| v.len()), |h| {
                group.is_some_and(|v| v.get_field(h).is_some())
            })
        }))?;
        require(plan.relevant(spec.required).all(|r| plan.checks(r)))?;
        Ok(plan)
    }

    pub fn relevant(
        self,
        entries: &'static [Requirement],
    ) -> impl Iterator<Item = &'static Requirement> + use<> {
        let active = self.root.alternative;
        entries
            .iter()
            .filter(move |r| r.alternative == 0 || r.alternative == active)
    }

    pub fn path(self, req: &Requirement) -> &'a str {
        match req.group {
            Group::Exact(path) => path,
            _ => self.receiver,
        }
    }

    pub fn checks(self, req: &Requirement) -> bool {
        let path = self.path(req);
        let Some((name, crc)) = self.schema.field(path, req.handle) else {
            return false;
        };
        if req.spelling.is_none() {
            return name == req.name && crc == req.crc && req.group.matches(path);
        }
        Key::new(path, name, req.handle, crc, req.kind).is_some_and(|key| req.matches(key))
    }

    pub fn at(self, kind: Kind, h: u32) -> Result<&'static Requirement> {
        self.relevant(self.spec.required)
            .chain(self.relevant(self.spec.watch))
            .find(|r| r.kind == kind && r.handle == h)
            .filter(|r| self.checks(r))
            .ok_or(Error::Declaration)
    }

    pub fn member(self, h: u32) -> Result<()> {
        self.at(Kind::Member, h).map(|_| ())
    }

    pub fn param_group(self) -> Option<&'a str> {
        let req = self
            .relevant(self.spec.required)
            .chain(self.relevant(self.spec.watch))
            .find(|r| r.kind == Kind::Parameter)?;
        Some(self.path(req))
    }

    pub fn parameter(
        self,
        first: &FieldRecord,
        row: &FieldRecord,
        h: u32,
    ) -> Result<&'static Requirement> {
        let req = self.at(Kind::Parameter, h)?;
        require(
            same_source(first, row)
                && row.handle == self.root.handle
                && row.compatible_checksum == Some(req.crc)
                && row.field_name.as_deref().and_then(|s| s.split_once('.'))
                    == Some((self.root.name, req.name)),
        )?;
        Ok(req)
    }

    pub fn code(self, req: &Requirement, row: &FieldRecord) -> Result<u8> {
        let key = req.key_for(self.path(req)).ok_or(Error::Declaration)?;
        let codes = self
            .catalog
            .route_codes(self.route, key)
            .ok_or(Error::Unmeasured)?;
        crate::wire::code(row, codes.width)
            .filter(|&v| codes.contains(v))
            .ok_or(Error::Code)
    }
}
