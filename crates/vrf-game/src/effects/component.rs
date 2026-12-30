#![forbid(unsafe_code)]

use super::{Builder, Change, End, Error, History, Lifetime, Position};
use vrf_decode::wire::{ActiveGameplayEffect, GameplayEffectDelta};
use vrf_records::{FxHashMap, PacketSchema};

#[derive(Default)]
pub(super) struct Component {
    key: i32,
    active: FxHashMap<i32, usize>,
}
impl Component {
    pub(super) fn open(&self) -> u64 {
        self.active.len() as u64
    }
    pub(super) fn interrupt(&mut self, history: &mut History, end: End) {
        history.coverage.interrupted_histories += self.open();
        for (_, i) in self.active.drain() {
            history.lifetimes[i].end = end
        }
    }
}

impl Builder {
    pub(super) fn apply(
        &mut self,
        owner: (u32, u32),
        at: Position,
        delta: &GameplayEffectDelta,
        schema: PacketSchema<'_>,
    ) -> Result<(), Error> {
        let state = self.components.entry(owner).or_default();
        if state.key != delta.header.base_replication_key {
            self.history.coverage.key_gaps += 1;
            state.interrupt(&mut self.history, End::KeyGap(at));
        }
        state.key = at.array_replication_key;
        let counts = &mut self.history.coverage;
        counts.deleted_items += delta.deleted_replication_ids.len() as u64;
        for id in &delta.deleted_replication_ids {
            if let Some(index) = state.active.remove(id) {
                self.history.lifetimes[index].end = End::Deleted(at);
                counts.deleted_histories += 1;
            } else {
                counts.orphan_deletions += 1
            }
        }
        for item in &delta.changed_items {
            counts.changed_items += 1;
            counts.modified_attributes += item.modified_attributes.len() as u64;
            counts.evaluated_magnitudes += item.evaluated_magnitudes.len() as u64;
            let def = item.definition_net_guid;
            let path = schema.guid(def).ok_or(Error::Definition)?.0;
            let previous = state.active.get(&item.replication_id).copied();
            let repeat = previous.filter(|&i| self.history.lifetimes[i].definition_net_guid == def);
            let lifetime = if let Some(i) = repeat {
                let current = &mut self.history.lifetimes[i];
                if current.definition_path.as_ref() != path {
                    return Err(Error::Definition);
                }
                counts.repeated_updates += 1;
                if current.last_start_server_world_time != item.start_server_world_time {
                    current.start_time_changes += 1;
                    counts.start_time_changes += 1;
                }
                current.observations += 1;
                current.last = at;
                current.last_start_server_world_time = item.start_server_world_time;
                current.last_duration = item.duration;
                current.last_stack_count = item.stack_count;
                i
            } else {
                if let Some(i) = previous {
                    self.history.lifetimes[i].end = End::DefinitionConflict(at);
                    counts.definition_conflicts += 1;
                    counts.interrupted_histories += 1;
                }
                let i = self.history.lifetimes.len();
                let interned = self.paths.entry(def).or_insert_with(|| path.into());
                if interned.as_ref() != path {
                    *interned = path.into()
                }
                self.history
                    .lifetimes
                    .push(Lifetime::new(owner, at, item, interned.clone()));
                state.active.insert(item.replication_id, i);
                counts.first_observations += 1;
                i
            };
            if let Some(log) = &mut self.history.changes {
                log.push(Change {
                    lifetime,
                    at,
                    context: item.context,
                    start_server_world_time: item.start_server_world_time,
                    duration: item.duration,
                    period: item.period,
                    stack_count: item.stack_count,
                });
            }
        }
        Ok(())
    }
}

impl Lifetime {
    fn new(
        owner: (u32, u32),
        at: Position,
        item: &ActiveGameplayEffect,
        definition_path: std::sync::Arc<str>,
    ) -> Self {
        Self {
            actor_net_guid: owner.0,
            object_net_guid: owner.1,
            replication_id: item.replication_id,
            definition_net_guid: item.definition_net_guid,
            definition_path,
            first: at,
            last: at,
            observations: 1,
            start_time_changes: 0,
            last_start_server_world_time: item.start_server_world_time,
            last_duration: item.duration,
            last_stack_count: item.stack_count,
            end: End::StreamEnd,
        }
    }
}
