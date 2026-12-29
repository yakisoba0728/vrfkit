//! A component's signed array keys and replication ID namespace. Keep
//! indices into the output so interruptions never reorder the history.
use super::{End, Error, History, Lifetime, Position};
use crate::PacketSchema;
use crate::wire::{ActiveGameplayEffect, GameplayEffectDelta};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Component {
    key: i32,
    active: BTreeMap<i32, usize>,
}

impl Component {
    pub(super) fn open(&self) -> u64 {
        self.active.len() as u64
    }

    pub(super) fn interrupt(&mut self, history: &mut History, end: End) {
        history.coverage.interrupted_histories += self.open();
        for &index in self.active.values() {
            history.lifetimes[index].end = end;
        }
        self.active.clear();
    }

    pub(super) fn apply(
        &mut self,
        history: &mut History,
        owner: (u32, u32),
        at: Position,
        delta: &GameplayEffectDelta,
        schema: PacketSchema<'_>,
    ) -> Result<(), Error> {
        if self.key != delta.header.base_replication_key {
            history.coverage.key_gaps += 1;
            self.interrupt(history, End::KeyGap(at));
        }
        self.key = delta.header.array_replication_key;
        for id in &delta.deleted_replication_ids {
            history.coverage.deleted_items += 1;
            if let Some(index) = self.active.remove(id) {
                history.lifetimes[index].end = End::Deleted(at);
                history.coverage.deleted_histories += 1;
            } else {
                history.coverage.orphan_deletions += 1;
            }
        }
        for change in &delta.changed_items {
            self.change(history, owner, at, change, schema)?;
            if let Some(writes) = &mut history.changes {
                let lifetime = *self
                    .active
                    .get(&change.replication_id)
                    .ok_or(Error::Incomplete)?;
                writes.push(super::Change {
                    lifetime,
                    at,
                    context: change.context,
                    start_server_world_time: change.start_server_world_time,
                    duration: change.duration,
                    period: change.period,
                    stack_count: change.stack_count,
                });
            }
        }
        Ok(())
    }

    fn change(
        &mut self,
        history: &mut History,
        owner: (u32, u32),
        at: Position,
        change: &ActiveGameplayEffect,
        schema: PacketSchema<'_>,
    ) -> Result<(), Error> {
        let c = &mut history.coverage;
        c.changed_items += 1;
        c.modified_attributes += change.modified_attributes.len() as u64;
        c.evaluated_magnitudes += change.evaluated_magnitudes.len() as u64;
        let id = change.replication_id;
        let def = change.definition_net_guid;
        if let Some(&previous) = self.active.get(&id) {
            let item = &mut history.lifetimes[previous];
            if item.definition_net_guid == def {
                if schema.guid(def).map(|g| g.0) != Some(&item.definition_path) {
                    return Err(Error::Definition);
                }
                c.repeated_updates += 1;
                if item.last_start_server_world_time != change.start_server_world_time {
                    item.start_time_changes += 1;
                    c.start_time_changes += 1;
                }
                item.observations += 1;
                item.last = at;
                item.last_start_server_world_time = change.start_server_world_time;
                item.last_duration = change.duration;
                item.last_stack_count = change.stack_count;
                return Ok(());
            }
            item.end = End::DefinitionConflict(at);
            c.definition_conflicts += 1;
            c.interrupted_histories += 1;
        }
        let definition_path = schema
            .0
            .get_path_arc_by_guid(def)
            .ok_or(Error::Definition)?;
        c.first_observations += 1;
        self.active.insert(id, history.lifetimes.len());
        history.lifetimes.push(Lifetime {
            actor_net_guid: owner.0,
            object_net_guid: owner.1,
            replication_id: id,
            definition_net_guid: def,
            definition_path,
            first: at,
            last: at,
            observations: 1,
            start_time_changes: 0,
            last_start_server_world_time: change.start_server_world_time,
            last_duration: change.duration,
            last_stack_count: change.stack_count,
            end: End::StreamEnd,
        });
        Ok(())
    }
}
