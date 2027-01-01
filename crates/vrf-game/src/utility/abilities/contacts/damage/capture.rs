#![forbid(unsafe_code)]

//! Retain only the damage columns used by this projection, resolving
//! component names while their packet registry is still borrowed.
use super::{placed::Placed, *};
use crate::{actors::Actors, projection, scores};
use std::collections::BTreeMap;
use vrf_decode::{
    Counts, Route, Value,
    wire::health::{Damage, Update},
};
use vrf_engine::{ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, PacketSchema};

const ROUTES: &[Route] = scores::Builder::WIRE_ROUTES;

struct Pending {
    first: Position,
    last: u64,
    receiver: Option<u64>,
    id: u32,
    origin: FVector,
    impact: Option<FVector>,
    taken: f32,
    dealt: f32,
    timestamp: f32,
    character: u32,
    instigator: u32,
    pawn: u32,
    player_state: u32,
    killed: bool,
    changes: Option<Vec<Section>>,
}

fn sections(d: &Damage, schema: PacketSchema<'_>) -> Option<Vec<Section>> {
    Some(
        d.life_changes
            .as_ref()?
            .iter()
            .map(|&change| {
                let info = schema
                    .guid(change.component_net_guid)
                    .filter(|_| change.component_net_guid != 0);
                Section {
                    change,
                    name: info.map(|(s, _)| s.into()),
                    outer: info.and_then(|(_, o)| o),
                }
            })
            .collect(),
    )
}

#[derive(Default)]
pub(crate) struct Builder {
    channels: BTreeMap<u32, u32>,
    placed: Placed,
    counts: Counts,
    pending: Vec<Pending>,
    result: History,
}
impl Builder {
    fn receiver(&self, actors: &Actors, row: &FieldRecord) -> Option<u64> {
        if row.actor_net_guid % 2 == 1 {
            return self.placed.receiver(row);
        }
        actors.class_at(row)?;
        Some(actors.get(row.actor_net_guid)?.opened.ordinal)
    }

    pub fn observe(
        &mut self,
        actors: &Actors,
        rows: ReplayRecords<'_>,
        base: u64,
    ) -> Result<(), Error> {
        let actor_base = actors
            .rows
            .checked_sub(rows.actors.len() as u64)
            .ok_or(Error::Incomplete)?;
        for (i, op) in rows.actors.iter().enumerate() {
            let id = op.actor_net_guid;
            if id % 2 == 1 {
                self.placed.observe(actor_base + i as u64, op);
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
        let values = rows
            .wire_values
            .filter(|_| ROUTES.iter().all(|&r| rows.wire_routes.contains(r)))
            .ok_or(Error::MissingWire)?;
        let mut end = 0;
        for v in values.iter().filter(|v| ROUTES.contains(&v.route)) {
            let fields = v
                .source(rows.fields)
                .filter(|_| v.fields.start >= end)
                .ok_or(Error::Incomplete)?;
            let row = fields.first().ok_or(Error::Incomplete)?;
            end = v.fields.end;
            self.counts.get_mut(v.route).observe(fields, &v.value);
            let first = Position::new(row, base + v.fields.start as u64);
            let last = base + end as u64 - 1;
            let d = match &v.value {
                Err(e) => {
                    self.result.refused.push(Refusal {
                        first,
                        last_row: last,
                        reason: Issue::Wire(e.clone()),
                    });
                    continue;
                }
                Ok(Value::Health(call)) => match &call.update {
                    Update::Damage(d) if d.point.is_some() == (v.route == Route::DamagePoint) => d,
                    _ => return Err(Error::Incomplete),
                },
                _ => return Err(Error::Incomplete),
            };
            let id = d.damage_causer;
            if id == 0
                || id % 2 == 1
                || actors.get(id).is_some() && !self.channels.contains_key(&id)
            {
                self.result.other_causers += 1;
                continue;
            }
            self.pending.push(Pending {
                first,
                last,
                receiver: self.receiver(actors, row),
                id,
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
                changes: sections(d, rows.schema),
            });
        }
        Ok(())
    }
    pub fn finish(self, replay: &ReplaySummary, actors: &Actors) -> Result<History, Error> {
        let totals = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        for &route in ROUTES {
            if !totals.routes.contains(route) {
                return Err(Error::MissingWire);
            }
            if totals.get(route) != self.counts.get(route) {
                return Err(Error::Incomplete);
            }
        }
        let mut h = self.result;
        h.layout_supported =
            vrf_decode::damage_assists::Layout::for_branch(projection::branch(replay)).is_some();
        for p in self.pending {
            let Some(&channel) = self.channels.get(&p.id) else {
                h.other_causers += 1;
                continue;
            };
            let refuse = |reason| Refusal {
                first: p.first,
                last_row: p.last,
                reason,
            };
            let Some(causer) = Lifetime::read(actors, p.id, channel) else {
                h.refused.push(refuse(Issue::CauserConflict));
                continue;
            };
            let id = p.first.source.actor_net_guid;
            let valid = if id % 2 == 1 {
                self.placed.valid(id)
            } else {
                actors.consistent(p.first.source)
            };
            let Some(receiver_opening) = p.receiver.filter(|_| valid) else {
                h.refused.push(refuse(Issue::Receiver));
                continue;
            };
            h.hits.push(Hit {
                at: p.first,
                last_row: p.last,
                receiver_opening,
                receiver_class: actors.get(id).map(|a| a.class.clone()),
                timing: Timing::at(&causer, p.first),
                causer,
                origin: p.origin,
                impact: p.impact,
                taken: p.taken,
                dealt: p.dealt,
                timestamp: p.timestamp,
                character: p.character,
                instigator: p.instigator,
                pawn: p.pawn,
                player_state: p.player_state,
                killed: p.killed,
                changes: p.changes,
            });
        }
        h.refused.sort_by_key(|r| r.first.field_row_ordinal);
        Ok(h)
    }
}
