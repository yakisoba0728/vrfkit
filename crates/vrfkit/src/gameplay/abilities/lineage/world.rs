//! Manager allocations and arena classes have independent reciprocal checks.
//! A pool entry may point forward, but proof of ownership never does.
use super::*;
use crate::{
    FieldRecord, PacketSchema, ReplayRecords,
    gameplay::{counters::declared, records, review::array},
    groups::BOMB_GAME_STATE,
    wire::health,
};
use std::collections::{BTreeMap, BTreeSet};
use vrf_bitio::BitReader;

const MANAGER: &str = "/Game/Characters/Paprika/S0/Ability_X/GameObject_Paprika_X_ForceProxyManager.GameObject_Paprika_X_ForceProxyManager_C";
const PROXY: &str = "/Game/Characters/Paprika/S0/Ability_X/Actor_Paprika_X_ForceModuleProxy.Actor_Paprika_X_ForceModuleProxy_C";
const ARENA: &str = "/Game/Characters/Sequoia/S0/Ability_X/Actor_Sequoia_X_StandardArena.Actor_Sequoia_X_StandardArena_C";
const SPACE: &str = "/Script/ShooterGame.PlayspaceComponent";
const AUTH: &str = "AuthPlayspaces";

fn packed(r: &mut BitReader<'_>) -> Option<u32> {
    r.read_minimal_int_packed().ok()?
}

fn members(raw: &[u8], bits: u32) -> Option<Vec<u32>> {
    let mut input = BitReader::with_bit_len(raw, u64::from(bits)).ok()?;
    if !vrf_decode::is_zero_padded(raw, bits) || packed(&mut input)? != 20 {
        return None;
    }
    let mut values = Vec::with_capacity(20);
    for index in 1..=20 {
        if packed(&mut input)? != index || packed(&mut input)? != 16 {
            return None;
        }
        let width = packed(&mut input)?;
        let mut item = input.sub_reader(u64::from(width)).ok()?;
        let value = packed(&mut item)?;
        if value == 0
            || value & 1 != 0
            || values.contains(&value)
            || !item.at_end()
            || packed(&mut input)? != 0
        {
            return None;
        }
        values.push(value);
    }
    (packed(&mut input)? == 0 && input.at_end()).then_some(values)
}

fn proxies(s: PacketSchema<'_>, f: &FieldRecord, version: &str) -> Option<Vec<u32>> {
    if !matches!(version, "13.09" | "13.10" | "13.11" | "china-13.11")
        || f.group_path.as_ref() != MANAGER
        || f.object_net_guid.is_some()
        || !f.value.is_none()
        || !declared(s, f, 14, "Proxies", 3196290948)
        || s.field(MANAGER, 15) != Some(("Proxies", 220253179))
    {
        return None;
    }
    members(f.raw_bits.as_deref()?, f.bit_count)
}

fn assigned(s: PacketSchema<'_>, f: &FieldRecord) -> Option<u32> {
    if f.group_path.as_ref() != ARENA
        || f.object_net_guid.is_some()
        || !declared(s, f, 14, "AssignedPlayspace", 2379229353)
    {
        return None;
    }
    let value = health::field_guid(f).ok()?;
    let (name, outer) = s.guid(value)?;
    let id = outer?;
    let (path, root) = s.guid(id)?;
    (value & 1 == 1
        && id & 1 == 1
        && root.is_none()
        && matches!(
            name,
            "Playspace_Sequoia_X_ArenaPlayspace1_C" | "Playspace_Sequoia_X_ArenaPlayspace2_C"
        )
        && path.strip_prefix("/Game/Characters/Sequoia/S0/Ability_X/") == name.strip_suffix("_C"))
    .then_some(value)
}

fn space(batch: ReplayRecords<'_>, index: usize, at: Position) -> Option<u32> {
    let f = &batch.fields[index];
    let s = batch.schema;
    let obj = f.object_net_guid?;
    if obj == 0
        || obj & 1 != 0
        || s.guid(obj) != Some(("Playspace", Some(f.actor_net_guid)))
        || !declared(s, f, 2, AUTH, 3019321445)
        || s.field(SPACE, 3) != Some((AUTH, 2423962200))
    {
        return None;
    }
    let rows = records::parent(batch.fields, index, AUTH);
    let window = array::decode(rows, at.field_row_ordinal, 2, false, |parent, h| {
        (parent == 2 && h == 3).then_some((3, AUTH, false))
    })?;
    let [element] = window.items.as_slice() else {
        return None;
    };
    if window.size != 1 || element.index != 0 {
        return None;
    }
    health::field_guid(element.child(3)?.1).ok()
}

#[derive(Default)]
pub(super) struct World {
    pools: BTreeMap<u32, (Position, Vec<u32>)>,
    assigned: BTreeMap<u32, (Position, u32)>,
    spaces: BTreeMap<u32, (Position, u32)>,
    pub invalid: BTreeSet<u32>,
}

impl World {
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        index: usize,
        at: Position,
        version: &str,
    ) -> Option<()> {
        let f = &batch.fields[index];
        let id = f.actor_net_guid;
        let name = f.field_name.as_deref();
        let class = actors.get(id)?.class.as_ref();
        // Arena covers are separate subobjects with their own h14. Only
        // the declared Playspace component can contribute a component row.
        if f.object_net_guid.is_some() && f.group_path.as_ref() != SPACE {
            return Some(());
        }
        let duplicate = if class == MANAGER && (f.handle == 14 || name == Some("Proxies")) {
            self.pools
                .insert(id, (at, proxies(batch.schema, f, version)?))
                .is_some()
        } else if class == ARENA && f.group_path.as_ref() == SPACE {
            if f.handle != 2 && name != Some(AUTH) {
                return Some(());
            }
            self.spaces
                .insert(id, (at, space(batch, index, at)?))
                .is_some()
        } else if class == ARENA && (f.handle == 14 || name == Some("AssignedPlayspace")) {
            self.assigned
                .insert(id, (at, assigned(batch.schema, f)?))
                .is_some()
        } else {
            return Some(());
        };
        (!duplicate && actors.class_at(f) == Some(class)).then_some(())
    }

    pub fn relevant(class: &str) -> bool {
        matches!(class, MANAGER | ARENA)
    }

    pub fn resolve(
        &self,
        actors: &Actors,
        life: &Lifetime,
        writes: &[Write],
    ) -> Option<Infrastructure> {
        let id = life.actor;
        if self.invalid.contains(&id) || actors.get(id).is_none() {
            return None;
        }
        if life.path.as_ref() == MANAGER && writes.is_empty() {
            let (at, members) = self.pools.get(&id)?;
            return Some(Infrastructure {
                kind: WorldRole::Manager,
                at: *at,
                parent: id,
                witnesses: vec![*at],
                members: members.clone(),
            });
        }
        let [owner] = writes else { return None };
        if owner.role != EvidenceKind::Owner {
            return None;
        }
        let parent = owner.value?;
        let allocator = actors.get(parent)?;
        let (kind, witnesses, members) = match life.path.as_ref() {
            PROXY if !self.invalid.contains(&parent) && allocator.class.as_ref() == MANAGER => {
                let (at, list) = self.pools.get(&parent)?;
                if !list.contains(&id) {
                    return None;
                }
                (WorldRole::Proxy, vec![*at, owner.at], Vec::new())
            }
            ARENA if vrf_decode::canonical_group(&allocator.class) == BOMB_GAME_STATE => {
                let (a, class) = *self.assigned.get(&id)?;
                let (b, space) = *self.spaces.get(&id)?;
                if class != space {
                    return None;
                }
                (WorldRole::Arena, vec![owner.at, a, b], vec![class])
            }
            _ => return None,
        };
        let at = *witnesses.iter().max_by_key(|p| p.field_row_ordinal)?;
        (life.includes(at) && allocator.active(at.source)).then_some(Infrastructure {
            kind,
            at,
            parent,
            witnesses,
            members,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gameplay::tests::open;

    fn point(actor: u32, row: u32) -> Position {
        Position {
            field_row_ordinal: u64::from(row),
            source: RecordProvenance {
                packet_id: row,
                time_ms: row,
                actor_net_guid: actor,
                channel_index: actor,
                object_net_guid: None,
            },
        }
    }

    #[test]
    fn dense_proxy_membership_requires_distinct_dynamic_references_and_no_tail() {
        let mut raw = vec![40];
        for i in 1..=20 {
            raw.extend([2 * i, 32, 16, 4 * i, 0]);
        }
        raw.push(0);
        let bits = raw.len() as u32 * 8;
        let ids = members(&raw, bits).unwrap();
        assert_eq!(ids, (1..=20).map(|i| 2 * i).collect::<Vec<_>>());
        for (i, v) in [
            (0, 38),
            (1, 0),
            (2, 30),
            (3, 18),
            (4, 0),
            (4, 6),
            (4, 8),
            (5, 2),
        ] {
            let mut bad = raw.clone();
            bad[i] = v;
            assert!(members(&bad, bits).is_none());
        }
        for n in 0..bits {
            assert!(members(&raw[..n.div_ceil(8) as usize], n).is_none());
        }
        raw.push(0);
        assert!(members(&raw, bits + 8).is_none());
    }

    #[test]
    fn only_a_reciprocal_live_proxy_owner_completes_the_pool_link() {
        let mut actors = Actors::default();
        actors.observe(&open(2, MANAGER), |_| true);
        let mut proxy = open(4, PROXY);
        proxy.packet_id = 6;
        proxy.time_ms = 6;
        actors.observe(&proxy, |_| true);
        let life = Lifetime::read(&actors, 4, 4).unwrap();
        let mut world = World::default();
        world.pools.insert(2, (point(2, 3), vec![4]));
        let owner = |row, id| Write {
            at: point(4, row),
            role: EvidenceKind::Owner,
            value: Some(id),
        };
        let m = world.resolve(&actors, &life, &[owner(7, 2)]).unwrap();
        assert_eq!(m.at, point(4, 7));
        assert_eq!(m.witnesses[0], point(2, 3));
        assert!(world.resolve(&actors, &life, &[owner(5, 2)]).is_none());
        assert!(world.resolve(&actors, &life, &[owner(7, 8)]).is_none());
        assert!(world.resolve(&actors, &life, &[]).is_none());
        world.invalid.insert(2);
        assert!(world.resolve(&actors, &life, &[owner(7, 2)]).is_none());
    }

    #[test]
    fn arena_requires_both_class_references_and_a_supported_game_state() {
        let swift = crate::groups::SWIFT_STATE_CNC
            .strip_suffix("_ClassNetCache")
            .unwrap();
        for path in [BOMB_GAME_STATE, swift, MANAGER] {
            let mut actors = Actors::default();
            actors.observe(&open(2, path), |_| true);
            actors.observe(&open(4, ARENA), |_| true);
            let life = Lifetime::read(&actors, 4, 4).unwrap();
            let owner = Write {
                at: point(4, 2),
                role: EvidenceKind::Owner,
                value: Some(2),
            };
            let mut world = World::default();
            world.assigned.insert(4, (point(4, 3), 11));
            world.spaces.insert(4, (point(4, 4), 13));
            assert!(world.resolve(&actors, &life, &[owner]).is_none());
            world.spaces.insert(4, (point(4, 4), 11));
            assert_eq!(
                world.resolve(&actors, &life, &[owner]).is_some(),
                path != MANAGER
            );
        }
    }
}
