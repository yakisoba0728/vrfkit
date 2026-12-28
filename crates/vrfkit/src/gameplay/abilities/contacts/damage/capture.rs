use super::{Error, History, Hit, Issue, Lifetime, Refusal, Section, Timing, placed::Placed};
use crate::{
    FieldRecord, PacketSchema, ReplayRecords, ReplaySummary,
    gameplay::{actors::Actors, classes, counters::Position},
    wire::{
        self, Route, Value,
        health::{Damage, Update},
    },
};
use std::{collections::BTreeMap, sync::Arc};

const ROUTES: &[Route] = &[Route::DamageBase, Route::DamagePoint];

/// Defer the causer join until the lifetime checks are complete. Preserve
/// component ownership and recipient channel at the invocation itself.
struct Candidate {
    at: Position,
    last: u64,
    receiver: Option<u64>,
    damage: Box<Damage>,
    changes: Option<Vec<Section>>,
}

fn section(schema: PacketSchema<'_>, change: wire::health::Change) -> Section {
    let (name, outer) = schema
        .guid(change.component_net_guid)
        .filter(|_| change.component_net_guid != 0)
        .map(|(n, o)| (Some(Arc::from(n)), o))
        .unwrap_or_default();
    Section {
        change,
        name,
        outer,
    }
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    channels: BTreeMap<u32, u32>,
    placed: Placed,
    wire: wire::Counts,
    calls: Vec<Candidate>,
    history: History,
}

impl Builder {
    fn receiver(&self, actors: &Actors, row: &FieldRecord) -> Option<u64> {
        let id = row.actor_net_guid;
        if id & 1 != 0 {
            return self.placed.receiver(row);
        }
        actors.class_at(row)?;
        Some(actors.get(id)?.opened.ordinal)
    }

    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        start: u64,
    ) -> Result<(), Error> {
        let first_actor = actors
            .rows
            .checked_sub(batch.actors.len() as u64)
            .ok_or(Error::Incomplete)?;
        for (offset, op) in batch.actors.iter().enumerate() {
            let id = op.actor_net_guid;
            if id & 1 != 0 {
                self.placed.observe(first_actor + offset as u64, op);
            } else if id != 0
                && op.event == "open"
                && op
                    .class_path
                    .as_deref()
                    .and_then(classes::lookup)
                    .is_some_and(|c| c.ability.is_some())
            {
                self.channels.entry(id).or_insert(op.channel_index);
            }
        }
        let observations = batch
            .wire_values
            .filter(|_| ROUTES.iter().all(|r| batch.wire_routes.contains(*r)))
            .ok_or(Error::MissingWire)?;
        let mut next = 0;
        for obs in observations.iter().filter(|o| ROUTES.contains(&o.route)) {
            let rows = obs
                .source(batch.fields)
                .filter(|s| !s.is_empty() && obs.fields.start >= next)
                .ok_or(Error::Incomplete)?;
            next = obs.fields.end;
            self.wire.get_mut(obs.route).observe(rows, &obs.value);
            let first = &rows[0];
            let at = Position::new(first, start + obs.fields.start as u64);
            let last = start + next as u64 - 1;
            let d = match &obs.value {
                Ok(Value::Health(call)) => match &call.update {
                    Update::Damage(d) if d.point.is_some() == (obs.route == Route::DamagePoint) => {
                        d
                    }
                    _ => return Err(Error::Incomplete),
                },
                Err(e) => {
                    self.history.refused.push(Refusal {
                        first: at,
                        last_row: last,
                        reason: Issue::Wire(e.clone()),
                    });
                    continue;
                }
                _ => return Err(Error::Incomplete),
            };
            if d.damage_causer == 0
                || d.damage_causer & 1 != 0
                || (actors.get(d.damage_causer).is_some()
                    && !self.channels.contains_key(&d.damage_causer))
            {
                self.history.other_causers += 1;
                continue;
            }
            let changes = d.life_changes.as_ref().map(|v| {
                v.iter()
                    .map(|&change| section(batch.schema, change))
                    .collect()
            });
            self.calls.push(Candidate {
                at,
                last,
                receiver: self.receiver(actors, first),
                damage: d.clone(),
                changes,
            });
        }
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary, actors: &Actors) -> Result<History, Error> {
        let totals = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        for &route in ROUTES {
            if !totals.routes.contains(route) {
                return Err(Error::MissingWire);
            }
            if self.wire.get(route) != totals.get(route) {
                return Err(Error::Incomplete);
            }
        }
        let h = &mut self.history;
        h.layout_supported = vrf_decode::damage_assists::Layout::for_branch(
            &replay.metadata.header.replay_version.branch,
        )
        .is_some();
        for Candidate {
            at,
            last,
            receiver,
            damage: d,
            changes,
        } in self.calls
        {
            let Some(&channel) = self.channels.get(&d.damage_causer) else {
                h.other_causers += 1;
                continue;
            };
            let refused = |reason| Refusal {
                first: at,
                last_row: last,
                reason,
            };
            let Some(causer) = Lifetime::read(actors, d.damage_causer, channel) else {
                h.refused.push(refused(Issue::CauserConflict));
                continue;
            };
            let target = at.source.actor_net_guid;
            let Some(receiver_opening) = receiver.filter(|_| {
                if target & 1 == 0 {
                    actors.consistent(at.source)
                } else {
                    self.placed.valid(target)
                }
            }) else {
                h.refused.push(refused(Issue::Receiver));
                continue;
            };
            h.hits.push(Hit {
                at,
                last_row: last,
                receiver_opening,
                receiver_class: actors.get(target).map(|v| Arc::clone(&v.class)),
                timing: Timing::at(&causer, at),
                causer,
                origin: d.damage_origin,
                impact: d.point.as_ref().map(|p| p.impact_location),
                taken: d.damage_taken,
                dealt: d.damage_dealt,
                timestamp: d.net_timestamp,
                character: d.character,
                instigator: d.event_instigator,
                pawn: d.event_instigator_pawn,
                player_state: d.damager_player_state,
                killed: d.killed_target,
                changes,
            });
        }
        h.refused.sort_by_key(|e| e.first.field_row_ordinal);
        Ok(self.history)
    }
}
