#![forbid(unsafe_code)]

//! Pair the two counters only when the original rows were adjacent. A
//! native use may bind to prior reciprocal claims if all clock ties agree.
use super::{Balance, Builder, Error, Flag, Link, Player, Position, Step, Use, Write};
use crate::{
    GameplayKind,
    actors::Actors,
    counters::{Reference, declared, player},
    health::{Evidence, EvidenceKind},
    native_event_with_activity,
};
use std::collections::BTreeMap;
use vrf_decode::wire::health::{field_bool, field_int};
use vrf_engine::{EventChunk, ReplayRecords};

const FIELDS: [(&str, u32); 3] = [
    ("bUltimateActive", 451_234_599),
    ("NumUltimatePoints", 3_828_482_062),
    ("TotalAcquiredUltimatePoints", 256_783_480),
];

impl Builder {
    pub(super) fn native(&mut self, chunk: &EventChunk<'_>) -> Result<(), Error> {
        let ordinal = self.events;
        self.events += 1;
        if chunk.group != "characterUltimateUsed" {
            return Ok(());
        }
        let event = native_event_with_activity(chunk)
            .map_err(|source| Error::Event { ordinal, source })?
            .ok_or(Error::Incomplete)?;
        let GameplayKind::CharacterUltimateUsed { character } = event.kind else {
            return Err(Error::Incomplete);
        };
        self.history.uses.push(Use {
            event_row_ordinal: ordinal,
            time_ms: chunk.time1,
            character,
            link: None,
        });
        Ok(())
    }

    pub(super) fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let first = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let actors = &self.stream.actors;
        for (i, field) in rows.fields.iter().enumerate() {
            let row = first + i as u64;
            let invalid = Error::Field { row };
            if let Some(e) = Evidence::binding(actors, self.spawn, field, rows.schema, row) {
                let link = Reference::from_binding(e).ok_or(invalid)?;
                let collection = if e.kind == EvidenceKind::PlayerState {
                    &mut self.links.states
                } else {
                    &mut self.links.spawns
                };
                let writes = collection.entry(field.actor_net_guid).or_default();
                if writes
                    .last()
                    .is_some_and(|r| r.position.source.time_ms > field.time_ms)
                {
                    return Err(Error::Order { row });
                }
                writes.push(link);
                continue;
            }
            if !player(&field.group_path) {
                continue;
            }
            let column = field.handle.wrapping_sub(self.spawn + 2) as usize;
            let Some(&(name, crc)) = FIELDS.get(column) else {
                if FIELDS
                    .iter()
                    .any(|&(label, _)| field.field_name.as_deref() == Some(label))
                {
                    return Err(invalid);
                }
                continue;
            };
            if field.object_net_guid.is_some()
                || actors.class_at(field) != Some(&field.group_path)
                || !declared(rows.schema, field, field.handle, name, crc)
            {
                return Err(invalid);
            }
            let player = self
                .history
                .players
                .entry(field.actor_net_guid)
                .or_default();
            let position = Position::new(field, row);
            if column == 0 {
                if player
                    .flags
                    .last()
                    .is_some_and(|flag| flag.position.source.time_ms >= field.time_ms)
                {
                    return Err(Error::Order { row });
                }
                player.flags.push(Flag {
                    position,
                    active: field_bool(field).map_err(|_| invalid)?,
                });
            } else {
                let value = field_int(field).map_err(|_| invalid)?;
                player.write(Write { position, value }, column == 1)?;
            }
        }
        Ok(())
    }
}

impl Player {
    fn write(&mut self, write: Write, held: bool) -> Result<(), Error> {
        let row = write.position.field_row_ordinal;
        let time_ms = write.position.source.time_ms;
        if let Some(previous) = self.steps.last_mut() {
            if time_ms < previous.time_ms {
                return Err(Error::Order { row });
            }
            if time_ms == previous.time_ms {
                let first = previous.held.ok_or(Error::Order { row })?;
                if held
                    || previous.acquired.is_some()
                    || first.position.source != write.position.source
                    || first.position.field_row_ordinal.checked_add(1) != Some(row)
                {
                    return Err(Error::Order { row });
                }
                previous.acquired = Some(write);
                return Ok(());
            }
        }
        self.steps.push(Step {
            time_ms,
            held: held.then_some(write),
            acquired: (!held).then_some(write),
            balance: Balance::default(),
            change: None,
        });
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Links {
    states: BTreeMap<u32, Vec<Reference>>,
    spawns: BTreeMap<u32, Vec<Reference>>,
}

fn at(writes: &[Reference], time: u32) -> (Option<Reference>, &[Reference]) {
    let (before, rest) =
        writes.split_at(writes.partition_point(|w| w.position.source.time_ms < time));
    (
        before.last().copied(),
        &rest[..rest.partition_point(|w| w.position.source.time_ms == time)],
    )
}

impl Links {
    pub fn resolve(&self, actors: &Actors, pawn: u32, time: u32) -> Option<Link> {
        let stable = |rows: &[Reference]| {
            let (previous, ties) = at(rows, time);
            let edge = previous?;
            let actor = actors.get(edge.position.source.actor_net_guid)?;
            (actor.active(edge.position.source)
                && actor.closed.is_none_or(|end| end.time > time)
                && ties.iter().all(|new| new.target == edge.target))
            .then_some(edge)
        };
        let link = stable(self.states.get(&pawn)?)?;
        let state = link.target;
        let spawn = stable(self.spawns.get(&state)?)?;
        if spawn.target != pawn || !player(&actors.get(state)?.class) {
            return None;
        }
        for (&id, rows) in &self.spawns {
            if id == state
                || actors
                    .get(id)
                    .and_then(|a| a.closed)
                    .is_some_and(|end| end.time < time)
            {
                continue;
            }
            let (before, ties) = at(rows, time);
            if before.is_some_and(|r| r.target == pawn) || ties.iter().any(|r| r.target == pawn) {
                return None;
            }
        }
        Some(Link {
            position: link.position,
            spawned_character: spawn.position,
            player_state_net_guid: state,
        })
    }
}
