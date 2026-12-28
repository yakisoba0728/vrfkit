//! Admit only direct PlayerState counters and current pawn links.

use super::{Balance, Builder, Error, Flag, Link, Player, Position, Step, Use, Write};
use crate::gameplay::{
    GameplayKind,
    actors::Actors,
    counters::{Reference, declared, player},
    health::{Evidence, EvidenceKind},
    native_event_with_activity,
};
use crate::wire::health::{field_bool, field_int};
use crate::{EventChunk, ReplayRecords};
use std::collections::BTreeMap;

const COLUMNS: [(&str, u32); 3] = [
    ("bUltimateActive", 451_234_599),
    ("NumUltimatePoints", 3_828_482_062),
    ("TotalAcquiredUltimatePoints", 256_783_480),
];

impl Builder {
    pub(super) fn event(&mut self, chunk: &EventChunk<'_>) -> Result<(), Error> {
        let ordinal = self.events;
        self.events += 1;
        if chunk.group == "characterUltimateUsed" {
            let event = native_event_with_activity(chunk)
                .map_err(|source| Error::Event { ordinal, source })?;
            let Some(GameplayKind::CharacterUltimateUsed { character }) = event.map(|e| e.kind)
            else {
                return Err(Error::Incomplete);
            };
            self.history.uses.push(Use {
                event_row_ordinal: ordinal,
                time_ms: chunk.time1,
                character,
                link: None,
            });
        }
        Ok(())
    }

    pub(super) fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        let first = self.spawn + 2;
        for (i, f) in batch.fields.iter().enumerate() {
            let row = start + i as u64;
            if let Some(e) =
                Evidence::binding(&self.stream.actors, self.spawn, f, batch.schema, row)
            {
                let link = Reference::from_binding(e).ok_or(Error::Field { row })?;
                let links = if e.kind == EvidenceKind::PlayerState {
                    &mut self.links.states
                } else {
                    &mut self.links.spawns
                };
                let writes = links.entry(f.actor_net_guid).or_default();
                if writes
                    .last()
                    .is_some_and(|l| l.position.source.time_ms > f.time_ms)
                {
                    return Err(Error::Order { row });
                }
                writes.push(link);
                continue;
            }
            if !player(&f.group_path) {
                continue;
            }
            let index = f.handle.wrapping_sub(first) as usize;
            let Some(&(name, crc)) = COLUMNS.get(index) else {
                if COLUMNS
                    .iter()
                    .any(|&(n, _)| f.field_name.as_deref() == Some(n))
                {
                    return Err(Error::Field { row });
                }
                continue;
            };
            let invalid = Error::Field { row };
            if f.object_net_guid.is_some()
                || self.stream.actors.class_at(f) != Some(&*f.group_path)
                || !declared(batch.schema, f, f.handle, name, crc)
            {
                return Err(invalid);
            }
            let player = self.history.players.entry(f.actor_net_guid).or_default();
            let position = Position::new(f, row);
            if index == 0 {
                if player
                    .flags
                    .last()
                    .is_some_and(|flag| flag.position.source.time_ms >= f.time_ms)
                {
                    return Err(Error::Order { row });
                }
                player.flags.push(Flag {
                    position,
                    active: field_bool(f).map_err(|_| invalid)?,
                });
            } else {
                let value = field_int(f).map_err(|_| invalid)?;
                player.record(Write { position, value }, index == 1)?;
            }
        }
        Ok(())
    }
}

impl Player {
    pub(super) fn record(&mut self, write: Write, held: bool) -> Result<(), Error> {
        let row = write.position.field_row_ordinal;
        let time_ms = write.position.source.time_ms;
        if let Some(last) = self.steps.last_mut() {
            if last.time_ms > time_ms {
                return Err(Error::Order { row });
            }
            if last.time_ms == time_ms {
                if held
                    || last.acquired.is_some()
                    || !last.held.is_some_and(|w| {
                        w.position.field_row_ordinal.checked_add(1) == Some(row)
                            && w.position.source == write.position.source
                    })
                {
                    return Err(Error::Order { row });
                }
                last.acquired = Some(write);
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
    pub states: BTreeMap<u32, Vec<Reference>>,
    pub spawns: BTreeMap<u32, Vec<Reference>>,
}

fn around(writes: &[Reference], time_ms: u32) -> (Option<Reference>, &[Reference]) {
    let i = writes.partition_point(|w| w.position.source.time_ms < time_ms);
    let after = &writes[i..];
    let ties = after.partition_point(|w| w.position.source.time_ms == time_ms);
    (writes[..i].last().copied(), &after[..ties])
}

impl Links {
    pub fn resolve(&self, actors: &Actors, pawn: u32, time_ms: u32) -> Option<Link> {
        let stable = |writes: &[Reference]| {
            let (prior, ties) = around(writes, time_ms);
            let prior = prior?;
            let actor = actors.get(prior.position.source.actor_net_guid)?;
            (actors.consistent(prior.position.source)
                && actor.closed.is_none_or(|c| c.time > time_ms)
                && ties.iter().all(|w| w.target == prior.target))
            .then_some(prior)
        };
        let forward = stable(self.states.get(&pawn)?)?;
        let state = forward.target;
        let reverse = stable(self.spawns.get(&state)?)?;
        if reverse.target != pawn || !player(&actors.get(state)?.class) {
            return None;
        }
        // An event has no packet ordinal to disambiguate a competing claim.
        for (&other, writes) in &self.spawns {
            if other == state
                || actors
                    .get(other)
                    .is_some_and(|actor| actor.closed.is_some_and(|c| c.time < time_ms))
            {
                continue;
            }
            let (prior, ties) = around(writes, time_ms);
            if prior.is_some_and(|w| w.target == pawn) || ties.iter().any(|w| w.target == pawn) {
                return None;
            }
        }
        Some(Link {
            position: forward.position,
            spawned_character: reverse.position,
            player_state_net_guid: state,
        })
    }
}
