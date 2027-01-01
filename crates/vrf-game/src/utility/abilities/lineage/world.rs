#![forbid(unsafe_code)]

//! Certain ability actors have game-state or pool owners. Require the
//! reciprocal pool/playspace declaration before classifying a world actor.
use super::{Actors, EvidenceKind, Infrastructure, Lifetime, Position, WorldRole, Write};
use crate::{array, counters::declared, groups::STATE, records};
use std::collections::{BTreeMap, BTreeSet};
use vrf_base::Cursor;
use vrf_decode::wire::health;
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

const MANAGER: &str = "/Game/Characters/Paprika/S0/Ability_X/GameObject_Paprika_X_ForceProxyManager.GameObject_Paprika_X_ForceProxyManager_C";
const PROXY: &str = "/Game/Characters/Paprika/S0/Ability_X/Actor_Paprika_X_ForceModuleProxy.Actor_Paprika_X_ForceModuleProxy_C";
const ARENA: &str = "/Game/Characters/Sequoia/S0/Ability_X/Actor_Sequoia_X_StandardArena.Actor_Sequoia_X_StandardArena_C";
const SPACE: &str = "/Script/ShooterGame.PlayspaceComponent";
const AUTH: &str = "AuthPlayspaces";

fn packed(reader: &mut Cursor<'_>) -> Option<u32> {
    reader.read_minimal_int_packed().ok()?
}
fn pool(schema: PacketSchema<'_>, field: &FieldRecord, version: &str) -> Option<Vec<u32>> {
    if !matches!(version, "13.09" | "13.10" | "13.11" | "china-13.11")
        || field.group_path.as_ref() != MANAGER
        || field.object_net_guid.is_some()
        || !field.value.is_none()
        || !declared(schema, field, 14, "Proxies", 3_196_290_948)
        || schema.field(MANAGER, 15)? != ("Proxies", 220_253_179)
    {
        return None;
    }
    let raw = field.raw_bits.as_deref()?;
    let mut reader = Cursor::with_bit_len(raw, u64::from(field.bit_count)).ok()?;
    if !vrf_decode::is_zero_padded(raw, field.bit_count) || packed(&mut reader)? != 20 {
        return None;
    }
    let mut ids = Vec::with_capacity(20);
    for index in 1..=20 {
        if packed(&mut reader)? != index || packed(&mut reader)? != 16 {
            return None;
        }
        let bits = packed(&mut reader)?;
        let mut entry = reader.sub_reader(u64::from(bits)).ok()?;
        let id = packed(&mut entry)?;
        if id == 0
            || id % 2 != 0
            || ids.contains(&id)
            || !entry.at_end()
            || packed(&mut reader)? != 0
        {
            return None;
        }
        ids.push(id);
    }
    (packed(&mut reader)? == 0 && reader.at_end()).then_some(ids)
}

fn assigned(schema: PacketSchema<'_>, row: &FieldRecord) -> Option<u32> {
    if row.group_path.as_ref() != ARENA
        || row.object_net_guid.is_some()
        || !declared(schema, row, 14, "AssignedPlayspace", 2_379_229_353)
    {
        return None;
    }
    let id = health::field_guid(row).ok()?;
    let (name, parent) = schema.guid(id)?;
    let parent = parent?;
    let (asset, outer) = schema.guid(parent)?;
    if (id & parent & 1) == 0
        || outer.is_some()
        || !matches!(
            name,
            "Playspace_Sequoia_X_ArenaPlayspace1_C" | "Playspace_Sequoia_X_ArenaPlayspace2_C"
        )
    {
        return None;
    }
    (asset.strip_prefix("/Game/Characters/Sequoia/S0/Ability_X/")? == name.strip_suffix("_C")?)
        .then_some(id)
}
fn authorized(batch: ReplayRecords<'_>, i: usize, at: Position) -> Option<u32> {
    let row = &batch.fields[i];
    let object = row.object_net_guid?;
    if object == 0
        || object % 2 != 0
        || batch.schema.guid(object)? != ("Playspace", Some(row.actor_net_guid))
        || !declared(batch.schema, row, 2, AUTH, 3_019_321_445)
        || batch.schema.field(SPACE, 3)? != (AUTH, 2_423_962_200)
    {
        return None;
    }
    let slice = records::parent(batch.fields, i, AUTH);
    let patch = array::decode(slice, at.field_row_ordinal, 2, false, |parent, field| {
        (parent == 2 && field == 3).then_some((3, AUTH, false))
    })?;
    let [first] = patch.items.as_slice() else {
        return None;
    };
    if patch.size != 1 || first.index != 0 {
        return None;
    }
    health::field_guid(first.child(3)?.1).ok()
}

#[derive(Default)]
pub(super) struct World {
    pools: BTreeMap<u32, (Position, Vec<u32>)>,
    arenas: BTreeMap<u32, (Position, u32)>,
    spaces: BTreeMap<u32, (Position, u32)>,
    pub invalid: BTreeSet<u32>,
}
impl World {
    pub fn relevant(path: &str) -> bool {
        matches!(path, MANAGER | ARENA)
    }
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        i: usize,
        at: Position,
        version: &str,
    ) -> Option<()> {
        let row = &batch.fields[i];
        let id = row.actor_net_guid;
        let class = actors.get(id)?.class.as_ref();
        let space = row.group_path.as_ref() == SPACE;
        if row.object_net_guid.is_some() && !space {
            return Some(());
        }
        let selects = |slot, label| row.handle == slot || row.field_name.as_deref() == Some(label);
        let fresh = match class {
            MANAGER if selects(14, "Proxies") => self
                .pools
                .insert(id, (at, pool(batch.schema, row, version)?))
                .is_none(),
            ARENA if space && selects(2, AUTH) => self
                .spaces
                .insert(id, (at, authorized(batch, i, at)?))
                .is_none(),
            ARENA if !space && selects(14, "AssignedPlayspace") => self
                .arenas
                .insert(id, (at, assigned(batch.schema, row)?))
                .is_none(),
            _ => return Some(()),
        };
        (fresh && actors.class_at(row)? == class).then_some(())
    }
    pub fn resolve(
        &self,
        actors: &Actors,
        life: &Lifetime,
        refs: &[Write],
    ) -> Option<Infrastructure> {
        let id = life.actor;
        actors.get(id)?;
        if self.invalid.contains(&id) {
            return None;
        }
        if life.path.as_ref() == MANAGER && refs.is_empty() {
            let (at, members) = self.pools.get(&id)?;
            return Some(Infrastructure {
                kind: WorldRole::Manager,
                at: *at,
                parent: id,
                witnesses: vec![*at],
                members: members.clone(),
            });
        }
        let [owner] = refs else { return None };
        if owner.role != EvidenceKind::Owner {
            return None;
        }
        let parent = owner.value?;
        let root = actors.get(parent)?;
        let (kind, witnesses, members) = match life.path.as_ref() {
            PROXY if root.class.as_ref() == MANAGER && !self.invalid.contains(&parent) => {
                let (at, pool) = self.pools.get(&parent)?;
                if !pool.contains(&id) {
                    return None;
                }
                (WorldRole::Proxy, vec![*at, owner.at], Vec::new())
            }
            ARENA if vrf_decode::canonical_group(&root.class) == STATE => {
                let &(a, value) = self.arenas.get(&id)?;
                let &(b, space) = self.spaces.get(&id)?;
                if value != space {
                    return None;
                }
                (WorldRole::Arena, vec![owner.at, a, b], vec![space])
            }
            _ => return None,
        };
        let at = *witnesses.iter().max_by_key(|p| p.field_row_ordinal)?;
        (life.includes(at) && root.active(at.source)).then_some(Infrastructure {
            kind,
            at,
            parent,
            witnesses,
            members,
        })
    }
}
