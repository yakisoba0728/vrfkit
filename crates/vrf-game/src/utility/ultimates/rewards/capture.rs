#![forbid(unsafe_code)]

//! The raw array is authoritative. Any expanded children and the live
//! schema must corroborate each transmitted member.
use super::{Binding, History, Position, RewardWrite, Slots, TrackedRewards, presence};
use crate::{actors::Actors, array, context::Context, counters, groups::INFO, records::parent};
use std::collections::BTreeMap;
use vrf_data::{BuildId, Catalog, Scope};
use vrf_decode::{replicated::tracked_rewards, wire::health};
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

const ROOT: &str = "TrackedRewards";
const CRC: u32 = 976_048_801;
fn consistent(row: &FieldRecord, key: u32, value: &RewardWrite) -> bool {
    if row.value.is_none() {
        return true;
    }
    match key {
        10 => row.value_str() == value.name.as_deref(),
        11 => value
            .localized_name
            .as_ref()
            .is_some_and(|v| row.value_str() == Some(v.to_json().as_str())),
        12 => row.value_i64() == value.instances.map(i64::from),
        13 => row.value_i64() == value.grant_strategy.map(i64::from),
        14 => row.value_i64() == value.source.map(i64::from),
        _ => false,
    }
}

fn decode(
    actors: &Actors,
    schema: PacketSchema<'_>,
    fields: &[FieldRecord],
    at: Position,
    h: u32,
    version: &str,
) -> Option<TrackedRewards> {
    let row = fields.last()?;
    if row.object_net_guid.is_some()
        || row.group_path.as_ref() != INFO
        || actors.class_at(row) != Some(INFO)
        || !row.value.is_none()
        || !counters::declared(schema, row, h, ROOT, CRC)
    {
        return None;
    }
    let delta = tracked_rewards(row.raw_bits.as_deref()?, row.bit_count, h).ok()?;
    let catalog = Catalog::new(BuildId::for_version(version)?, Scope::Main);
    let declared = |key: u32| {
        let (name, checksum) = schema.field(INFO, h + key)?;
        Some(catalog.member(CRC, CRC, key, checksum, name)?.name)
    };
    let children = if fields.len() > 1 {
        let tree = array::decode(fields, at.field_row_ordinal, h, false, |_, slot| {
            let key = slot.checked_sub(h)?;
            Some((key, declared(key)?, false))
        })?;
        if tree.items.len() != delta.writes.len() {
            return None;
        }
        Some(tree)
    } else {
        None
    };
    for (i, write) in delta.writes.iter().enumerate() {
        let mut mask = presence(write);
        while mask != 0 {
            let key = mask.trailing_zeros() + 1;
            mask &= mask - 1;
            if let Some(tree) = &children {
                if !consistent(tree.items[i].child(key)?.1, key, write) {
                    return None;
                }
            } else {
                declared(key)?;
            }
        }
    }
    Some(delta)
}

struct Window {
    position: Position,
    direct: Option<Position>,
    patch: Option<TrackedRewards>,
}
#[derive(Default)]
pub(crate) struct Builder {
    links: BTreeMap<u32, (Position, u32)>,
    windows: Vec<Window>,
}
impl Builder {
    fn direct(&self, actors: &Actors, at: Position) -> Option<Position> {
        let mut states = self.links.values().filter_map(|&(p, target)| {
            (target == at.source.actor_net_guid
                && p.precedes(at)
                && actors.get(p.source.actor_net_guid)?.active(at.source))
            .then_some(p)
        });
        let state = states.next()?;
        states.next().is_none().then_some(state)
    }
    pub fn observe(&mut self, actors: &Actors, rows: ReplayRecords<'_>, base: u64, version: &str) {
        let link = if version <= "12.05" { 26 } else { 29 };
        let array = if version <= "12.03" { 21 } else { 18 };
        for (i, row) in rows.fields.iter().enumerate() {
            let name = row.field_name.as_deref();
            let id = row.actor_net_guid;
            if (row.handle == link || name == Some("PlayerInfo"))
                && counters::player(&row.group_path)
            {
                self.links.remove(&id);
                if row.object_net_guid.is_some()
                    || actors.class_at(row) != Some(&row.group_path)
                    || !counters::declared(rows.schema, row, link, "PlayerInfo", 2_773_443_645)
                {
                    continue;
                }
                if let Ok(target) = health::field_guid(row) {
                    if target != 0 && target & 1 == 0 {
                        self.links
                            .insert(id, (Position::new(row, base + i as u64), target));
                    }
                }
            } else if (name == Some(ROOT) || row.handle == array) && row.group_path.as_ref() == INFO
            {
                let position = Position::new(row, base + i as u64);
                let direct = self.direct(actors, position);
                let patch = decode(
                    actors,
                    rows.schema,
                    parent(rows.fields, i, ROOT),
                    position,
                    array,
                    version,
                );
                self.windows.push(Window {
                    position,
                    direct,
                    patch,
                });
            }
        }
    }
    pub fn finish(self, ctx: &Context) -> History {
        let mut prior = ctx.cursor();
        let mut out = History::default();
        let mut slots = BTreeMap::<u32, Slots>::new();
        for window in self.windows {
            let at = window.position;
            let id = at.source.actor_net_guid;
            let Some(patch) = window.patch else {
                slots.remove(&id);
                out.refused.push(at.field_row_ordinal);
                continue;
            };
            prior.before(at.field_row_ordinal);
            let binding = Binding {
                direct: window.direct,
                shared_owner_state: prior.reporter(id, at.source),
            };
            out.apply(slots.entry(id).or_default(), at, binding, patch);
        }
        out
    }
}
