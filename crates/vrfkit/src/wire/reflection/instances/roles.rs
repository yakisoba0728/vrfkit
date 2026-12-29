//! Aggregate evidence for unnamed actor roles. An array of base-class
//! pointers can rule out a placement. It cannot prove the referenced
//! actor's exact class, even on a unique match.

use super::{ActorRecord, Decoder, Error, InstanceReader, Scope, key, placed, properties};
use crate::wire::reflection::{Coverage, MemberValue, Value};
use crate::{FieldRecord, PacketSchema, ReplayRecords};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use vrf_schema::{FxHashMap, FxHashSet};

const PLUMMET: &str = "Plummet_Gameplay";
const ROOK: &str = "Rook_LiveStory_Permanent";

/// The two unbound placement families and previously supported controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RoleSource {
    Plummet,
    Rook,
    Control,
}

/// First failed check on one anonymous h3 or h12 write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
    /// A live placement, without an authoritative class binding.
    Unbound,
    MissingSupport,
    AmbiguousSupport,
    Declaration,
}

/// Counts for one main stream or one independent checkpoint. The wire
/// join is retrospective, with no effect on the packet-local decision.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RoleCounts {
    /// Keys are receiver family, proof outcome and anonymous handle.
    pub writes: BTreeMap<(RoleSource, RoleProof, u32), u64>,
    pub wire_windows: u64,
    pub wire_references: u64,
    /// Plummet writes referencing zero, one or multiple distinct Wires
    /// owners within the same stream, indexed by that capped count.
    pub wire_links: [u64; 3],
}

type Placement = (u32, String);

/// Ordered diagnostic pass. Allocate a new pass for each checkpoint.
/// The result contains only counters, never actor or placement identifiers.
pub struct RoleReader {
    reader: InstanceReader,
    counts: RoleCounts,
    meshes: FxHashMap<Placement, u64>,
    owners: FxHashMap<Placement, Option<u32>>,
    repeated: FxHashSet<(u32, u32)>,
}

impl Decoder {
    #[must_use]
    pub fn roles(self, scope: Scope) -> RoleReader {
        RoleReader {
            reader: self.instances(scope),
            counts: RoleCounts::default(),
            meshes: FxHashMap::default(),
            owners: FxHashMap::default(),
            repeated: FxHashSet::default(),
        }
    }
}

fn placement<'a>(schema: PacketSchema<'a>, id: u32, source: RoleSource) -> Option<&'a str> {
    let (name, Some(level)) = schema.guid(id)? else {
        return None;
    };
    let ("PersistentLevel", Some(world)) = schema.guid(level)? else {
        return None;
    };
    let (asset, Some(package)) = schema.guid(world)? else {
        return None;
    };
    if id & level & world & package & 1 == 0 {
        return None;
    }
    let valid = match source {
        RoleSource::Plummet => {
            asset == PLUMMET
                && placed(name, "StaticMeshActor")
                && schema.guid(package) == Some(("/Game/Maps/Plummet/Plummet_Gameplay", None))
        }
        RoleSource::Rook => {
            asset == ROOK
                && name == "LiveStory_Email_3"
                && schema.guid(package) == Some(("/Game/Maps/Rook/Rook_LiveStory_Permanent", None))
        }
        RoleSource::Control => false,
    };
    valid.then_some(name)
}

fn proof(
    decoder: Decoder,
    scope: Scope,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    live: &FxHashMap<(u32, u32), ActorRecord>,
    source: RoleSource,
    repeated: bool,
) -> RoleProof {
    static MESH: LazyLock<Coverage> =
        LazyLock::new(|| Coverage::parse("-------------------BBBBB--BBB"));
    static EMAIL: LazyLock<Coverage> =
        LazyLock::new(|| Coverage::parse("--B-----B--------------------"));
    let group = row.group_path.as_ref();
    let mut bindings = decoder
        .instance_bindings(group, row.handle, scope)
        .peekable();
    let measured = match source {
        RoleSource::Plummet => MESH.contains(decoder, scope),
        RoleSource::Rook => EMAIL.contains(decoder, scope),
        RoleSource::Control => bindings.peek().is_some(),
    };
    if !measured {
        return RoleProof::Scope;
    }
    let (ch, actor) = (row.channel_index, row.actor_net_guid);
    let Some(open) = live.get(&(ch, actor)) else {
        return RoleProof::MissingOpen;
    };
    if repeated || live.keys().any(|&(c, a)| (ch == c) != (actor == a)) {
        return RoleProof::AmbiguousOpen;
    }
    if row.object_net_guid.is_some()
        || !row.value.is_none()
        || schema.field(group, row.handle).is_some()
    {
        return RoleProof::Projection;
    }
    if row.bit_count != 3 {
        return RoleProof::Width;
    }
    let code = if row.handle == 3 { 1 } else { 3 };
    if row.raw_bits.as_deref() != Some(&[code][..]) {
        return RoleProof::Code;
    }
    if source != RoleSource::Control {
        return if open.class_path.is_none() && placement(schema, actor, source) == Some(group) {
            RoleProof::Unbound
        } else {
            RoleProof::Registration
        };
    }
    let mut contexts = bindings
        .filter(|b| b.instance.matches(schema, row, open))
        .peekable();
    if contexts.peek().is_none() {
        return RoleProof::Registration;
    }
    let mut supports = contexts.filter(|b| schema.slot_count(b.support) == Some(b.slots));
    if supports.next().is_none() {
        return RoleProof::MissingSupport;
    }
    if supports.next().is_some() {
        return RoleProof::AmbiguousSupport;
    }
    // Keep one authority for both the counterpart declaration and payload.
    match decoder.instance_property(schema, row, scope, Some(open)) {
        Some(Ok(_)) => RoleProof::Accepted,
        _ => RoleProof::Declaration,
    }
}

impl RoleReader {
    /// Feed every batch once, including opens, closes and dormancy events.
    /// Discard this pass on an order error.
    pub fn packet(&mut self, packet: ReplayRecords<'_>) -> Result<(), Error> {
        let (d, scope, schema) = (self.reader.decoder, self.reader.scope, packet.schema);
        // The ordinary reader allows idempotent refreshes. A second open
        // without an intervening close cannot prove a unique lifetime here.
        let mut opened = FxHashSet::default();
        for open in packet.actors.iter().filter(|a| a.event == "open") {
            let key = (open.channel_index, open.actor_net_guid);
            if self.reader.live.contains_key(&key) || !opened.insert(key) {
                self.repeated.insert(key);
            }
        }
        self.reader.visit(packet, |_, row, live| {
            if row.field_name.is_some() || row.compatible_checksum.is_some() {
                return;
            }
            let name = key(&row.group_path);
            if row.handle == 16
                && matches!(
                    name,
                    "RespawningPlummetShootable" | "RespawningPlummetShootable3"
                )
            {
                let open = live.get(&(row.channel_index, row.actor_net_guid));
                if let Some(Ok(property)) = d.instance_property(schema, row, scope, open) {
                    let Some(wires) = property.array() else {
                        return;
                    };
                    self.counts.wire_windows += 1;
                    for edit in &wires.edits {
                        let MemberValue::Scalar(Value::NetGuid(id)) = edit.members[0].value else {
                            continue;
                        };
                        self.counts.wire_references += 1;
                        if let Some(group) = placement(schema, id, RoleSource::Plummet) {
                            let owner = Some(row.actor_net_guid);
                            let entry = self.owners.entry((id, group.to_owned())).or_insert(owner);
                            if *entry != owner {
                                *entry = None;
                            }
                        }
                    }
                }
                return;
            }
            if !matches!(row.handle, 3 | 12) {
                return;
            }
            let source = match name {
                "StaticMeshActor" => RoleSource::Plummet,
                "LiveStory_Email_3" => RoleSource::Rook,
                _ if properties::role_candidate(name, row.handle) => RoleSource::Control,
                _ => return,
            };
            let repeated = self
                .repeated
                .contains(&(row.channel_index, row.actor_net_guid));
            let status = proof(d, scope, schema, row, live, source, repeated);
            *self
                .counts
                .writes
                .entry((source, status, row.handle))
                .or_default() += 1;
            if source == RoleSource::Plummet && status == RoleProof::Unbound {
                *self
                    .meshes
                    .entry((row.actor_net_guid, row.group_path.to_string()))
                    .or_default() += 1;
            }
        })?;
        for close in packet
            .actors
            .iter()
            .filter(|a| matches!(a.event, "close" | "dormant"))
        {
            self.repeated
                .remove(&(close.channel_index, close.actor_net_guid));
        }
        Ok(())
    }

    #[must_use]
    pub fn finish(mut self) -> RoleCounts {
        for (mesh, count) in self.meshes {
            let n = match self.owners.get(&mesh) {
                None => 0,
                Some(Some(_)) => 1,
                Some(None) => 2,
            };
            self.counts.wire_links[n] += count;
        }
        self.counts
    }
}
