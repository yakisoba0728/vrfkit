#![forbid(unsafe_code)]

//! Track the evidence for role writes separately from ordinary class
//! bindings. A measured placement alone never grants a class to its row.

use super::{
    Actors, Channel, Decoder, InstanceReader, MemberValue, Result, Scope, Value, base, closing,
    opening, properties, registered,
};
use crate::{Catalog, wire::Packet};
use std::{collections::BTreeMap, sync::Arc};
use vrf_data::reflection::{UNBOUND_ROLES, UnboundRole};
use vrf_records::{FieldRecord, FxHashMap, FxHashSet, PacketSchema};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum RoleSource {
    Plummet,
    Rook,
    Control,
}

impl RoleSource {
    fn placement(self) -> Option<&'static UnboundRole> {
        match self {
            Self::Plummet => Some(&UNBOUND_ROLES[0]),
            Self::Rook => Some(&UNBOUND_ROLES[1]),
            Self::Control => None,
        }
    }
    fn identify(name: &str, h: u32) -> Option<Self> {
        if !matches!(h, 3 | 12) {
            return None;
        }
        if name == UNBOUND_ROLES[0].instance.name {
            Some(Self::Plummet)
        } else if name == UNBOUND_ROLES[1].instance.name {
            Some(Self::Rook)
        } else {
            properties::role_candidate(name, h).then_some(Self::Control)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[non_exhaustive]
pub enum RoleProof {
    Accepted,
    Scope,
    MissingOpen,
    AmbiguousOpen,
    Registration,
    Projection,
    Width,
    Code,
    Unbound,
    MissingSupport,
    AmbiguousSupport,
    Declaration,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct RoleCounts {
    pub writes: BTreeMap<(RoleSource, RoleProof, u32), u64>,
    pub wire_windows: u64,
    pub wire_references: u64,
    /// Number of unbound writes with zero, one or multiple wire owners.
    pub wire_links: [u64; 3],
}

type Placement = (u32, Arc<str>);

#[derive(Default)]
struct Evidence {
    counts: RoleCounts,
    meshes: FxHashMap<Placement, u64>,
    owners: FxHashMap<Placement, Option<u32>>,
    repeated: FxHashSet<Channel>,
}

pub struct RoleReader {
    reader: InstanceReader,
    evidence: Evidence,
}

impl Decoder {
    #[must_use]
    pub fn roles(self, scope: Scope) -> RoleReader {
        RoleReader {
            reader: self.instances(scope),
            evidence: Evidence::default(),
        }
    }
}

fn placement(schema: PacketSchema<'_>, actor: u32, source: RoleSource) -> Option<&str> {
    let spec = source.placement()?;
    let (name, Some(level)) = schema.guid(actor)? else {
        return None;
    };
    let ("PersistentLevel", Some(world)) = schema.guid(level)? else {
        return None;
    };
    let (asset, Some(package)) = schema.guid(world)? else {
        return None;
    };
    (actor & level & world & package & 1 == 1
        && spec.instance.matches_name(name)
        && asset == spec.instance.context
        && schema.guid(package) == Some((spec.package, None)))
    .then_some(name)
}

fn prove(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    live: &Actors,
    source: RoleSource,
    repeated: bool,
) -> RoleProof {
    use RoleProof::*;
    let group = row.group_path.as_ref();
    let mut candidates = catalog.instance_bindings(group, row.handle).peekable();
    let active = match source.placement() {
        Some(spec) => spec.coverage.contains(catalog.build, catalog.scope),
        None => candidates.peek().is_some(),
    };
    if !active {
        return Scope;
    }
    let key = (row.channel_index, row.actor_net_guid);
    let Some(open) = live.get(&key) else {
        return MissingOpen;
    };
    if repeated || live.keys().any(|&(c, a)| (key.0 == c) ^ (key.1 == a)) {
        return AmbiguousOpen;
    }
    if row.object_net_guid.is_some()
        || !row.value.is_none()
        || schema.field(group, row.handle).is_some()
    {
        return Projection;
    }
    if row.bit_count != 3 {
        return Width;
    }
    let code = if row.handle == 3 { 1 } else { 3 };
    if row.raw_bits.as_deref() != Some(&[code][..]) {
        return Code;
    }
    if source != RoleSource::Control {
        return if open.class_path.is_none() && placement(schema, key.1, source) == Some(group) {
            Unbound
        } else {
            Registration
        };
    }

    let mut matching = candidates
        .filter(|b| registered(b.group.instance, schema, row, open))
        .peekable();
    if matching.peek().is_none() {
        return Registration;
    }
    let mut supported =
        matching.filter(|b| schema.slot_count(b.group.support) == Some(b.group.slots));
    if supported.next().is_none() {
        return MissingSupport;
    }
    if supported.next().is_some() {
        return AmbiguousSupport;
    }
    if matches!(
        Decoder::from(catalog.build).instance_property(schema, row, catalog.scope, Some(open)),
        Some(Ok(_))
    ) {
        Accepted
    } else {
        Declaration
    }
}

impl Evidence {
    fn links(
        &mut self,
        catalog: Catalog,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        live: &Actors,
    ) {
        let open = live.get(&(row.channel_index, row.actor_net_guid));
        let Some(Ok(property)) =
            Decoder::from(catalog.build).instance_property(schema, row, catalog.scope, open)
        else {
            return;
        };
        let Some(delta) = property.array() else {
            return;
        };
        self.counts.wire_windows += 1;
        for edit in &delta.edits {
            let Some(MemberValue::Scalar(Value::NetGuid(id))) =
                edit.members.first().map(|m| &m.value)
            else {
                continue;
            };
            self.counts.wire_references += 1;
            if let Some(name) = placement(schema, *id, RoleSource::Plummet) {
                let owner = Some(row.actor_net_guid);
                let previous = self.owners.entry((*id, name.into())).or_insert(owner);
                if *previous != owner {
                    *previous = None
                }
            }
        }
    }

    fn observe(
        &mut self,
        catalog: Catalog,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        live: &Actors,
    ) {
        if row.field_name.is_some() || row.compatible_checksum.is_some() {
            return;
        }
        let name = base(&row.group_path);
        if row.handle == 16
            && matches!(
                name,
                "RespawningPlummetShootable" | "RespawningPlummetShootable3"
            )
        {
            self.links(catalog, schema, row, live);
            return;
        }
        let Some(source) = RoleSource::identify(name, row.handle) else {
            return;
        };
        let repeated = self
            .repeated
            .contains(&(row.channel_index, row.actor_net_guid));
        let status = prove(catalog, schema, row, live, source, repeated);
        *self
            .counts
            .writes
            .entry((source, status, row.handle))
            .or_default() += 1;
        if source == RoleSource::Plummet && status == RoleProof::Unbound {
            *self
                .meshes
                .entry((row.actor_net_guid, row.group_path.clone()))
                .or_default() += 1;
        }
    }
}

impl RoleReader {
    pub fn packet(&mut self, packet: Packet<'_>) -> Result<()> {
        let mut opened = FxHashSet::default();
        for open in opening(packet) {
            let key = (open.channel_index, open.actor_net_guid);
            if self.reader.live.contains_key(&key) || !opened.insert(key) {
                self.evidence.repeated.insert(key);
            }
        }
        let catalog = self.reader.decoder.catalog(self.reader.scope);
        self.reader.visit(packet, |_, row, live| {
            self.evidence.observe(catalog, packet.schema, row, live)
        })?;
        for key in closing(packet) {
            self.evidence.repeated.remove(&key);
        }
        Ok(())
    }

    #[must_use]
    pub fn finish(self) -> RoleCounts {
        let Evidence {
            mut counts,
            meshes,
            owners,
            ..
        } = self.evidence;
        for (mesh, n) in meshes {
            let bucket = match owners.get(&mesh) {
                None => 0,
                Some(Some(_)) => 1,
                Some(None) => 2,
            };
            counts.wire_links[bucket] += n;
        }
        counts
    }
}
