#![forbid(unsafe_code)]

//! Retain every potential lifetime, including unrecognized classes.
//! World infrastructure and static owner references are additional evidence.
use super::{
    Actors, History, Lifetime, Observation, Pair, Position, Record, Refusal, RosterError, Write,
    classes,
    graph::{Claims, Graph},
    world::World,
};
use crate::{
    Roster,
    context::Context,
    counters::declared,
    health::{Evidence, EvidenceKind, EvidenceValue},
};
use std::collections::BTreeMap;
use vrf_decode::wire::health;
use vrf_engine::ReplayRecords;

fn candidate(class: &str) -> bool {
    if classes::lookup(class).is_some_and(|c| c.ability.is_some()) {
        return true;
    }
    let Some((agent, path)) = class
        .strip_prefix("/Game/Characters/")
        .and_then(|v| v.split_once('/'))
    else {
        return false;
    };
    let Some((folders, _)) = path.rsplit_once('/') else {
        return false;
    };
    !agent.is_empty()
        && !agent.starts_with('_')
        && path.split('/').all(|s| !s.is_empty())
        && folders.split('/').any(|s| {
            s.eq_ignore_ascii_case("abilities")
                || s.get(..8)
                    .is_some_and(|v| v.eq_ignore_ascii_case("ability_"))
        })
}

pub(super) struct Track {
    pub life: Lifetime,
    pub refs: Vec<Write>,
    pub observations: Vec<Observation>,
}
impl Track {
    pub fn update(&mut self, at: Position, current: Option<Observation>) {
        if let Some(last) = self
            .observations
            .last_mut()
            .filter(|o| o.changed_at.is_none())
        {
            if let Some(next) = &current {
                if last.primary == next.primary
                    && last.owner == next.owner
                    && last.corroboration == next.corroboration
                {
                    if last.possession.is_none() {
                        last.possession.clone_from(&next.possession);
                    }
                    return;
                }
            }
            last.changed_at = Some(at);
        }
        self.observations.extend(current);
    }

    fn record(self, actors: &Actors, claims: &Claims, world: &World, replacing: bool) -> Record {
        let id = self.life.actor;
        let lifetime = Lifetime::read(actors, id, self.life.channel);
        let valid = lifetime.is_some();
        let lifetime = lifetime.unwrap_or(self.life);
        let ordinary_body = if valid {
            claims.ordinary(&self.refs)
        } else {
            None
        };
        let pairs = self
            .refs
            .windows(2)
            .filter_map(|p| Pair::read(p[0], p[1]))
            .collect();
        let infrastructure = world.resolve(actors, &lifetime, &self.refs);
        let mut output = Record {
            lifetime,
            references: self.refs,
            ordinary_body,
            observations: self.observations,
            pairs,
            infrastructure,
            refusal: None,
        };
        output.refusal = output.validate(valid, world.invalid.contains(&id), replacing);
        output
    }
}
impl Record {
    fn validate(&self, valid: bool, invalid_world: bool, replacing: bool) -> Option<Refusal> {
        if !valid {
            return Some(Refusal::Lifetime);
        }
        if self.lifetime.class().is_none() {
            return Some(Refusal::Class);
        }
        if invalid_world || self.references.iter().any(|w| w.value.is_none()) {
            return Some(Refusal::InvalidWrite);
        }
        if replacing && self.pairs.len() * 2 != self.references.len() {
            return Some(Refusal::UnpairedReplacement);
        }
        let instigators = || {
            self.references
                .iter()
                .filter(|e| e.role == EvidenceKind::Instigator)
        };
        let paths = || instigators().filter(|w| w.value.is_some_and(|id| id != 0));
        if self.observations.is_empty() && self.infrastructure.is_none() {
            return Some(if paths().next().is_some() {
                Refusal::NoLivePath
            } else if instigators().next().is_some() {
                Refusal::Cleared
            } else {
                Refusal::NoInstigator
            });
        }
        if paths().any(|w| {
            !self
                .observations
                .iter()
                .any(|o| o.primary.steps.first() == Some(w))
        }) {
            return Some(Refusal::Partial);
        }
        let mut players = self
            .observations
            .iter()
            .map(|o| o.primary.body.player_state_net_guid);
        players
            .next()
            .is_some_and(|id| players.any(|p| p != id))
            .then_some(Refusal::StateConflict)
    }
}
#[derive(Default)]
pub(crate) struct Builder {
    tracks: BTreeMap<u32, Track>,
    world: World,
    statics: BTreeMap<u64, u32>,
    refused: Vec<u64>,
}
impl Builder {
    pub fn observe(&mut self, actors: &Actors, batch: ReplayRecords<'_>, base: u64, version: &str) {
        for row in batch
            .actors
            .iter()
            .filter(|a| a.event == "open" && a.class_path.as_deref().is_some_and(candidate))
        {
            if let Some(life) = Lifetime::read(actors, row.actor_net_guid, row.channel_index) {
                self.tracks.entry(life.actor).or_insert_with(|| Track {
                    life,
                    refs: Vec::new(),
                    observations: Vec::new(),
                });
            }
        }
        for (i, row) in batch.fields.iter().enumerate() {
            let id = row.actor_net_guid;
            let Some(track) = self.tracks.get(&id) else {
                continue;
            };
            let ordinal = base + i as u64;
            if row.object_net_guid.is_none()
                && row.handle == 11
                && row.value_i64().is_some_and(|n| n & 1 != 0)
                && actors.class_at(row) == Some(row.group_path.as_ref())
                && declared(batch.schema, row, 11, "Owner", 1_022_089_157)
            {
                if let Ok(value) = health::field_guid(row) {
                    self.statics.insert(ordinal, value);
                }
            }
            if World::relevant(&track.life.path)
                && self
                    .world
                    .observe(actors, batch, i, Position::new(row, ordinal), version)
                    .is_none()
            {
                self.world.invalid.insert(id);
                self.refused.push(ordinal);
            }
        }
    }
    fn write(&self, e: &Evidence) -> Write {
        let at = Position {
            field_row_ordinal: e.row_ordinal,
            source: e.source,
        };
        let value = match e.value {
            Some(EvidenceValue::Reference(id)) => Some(id),
            _ => self.statics.get(&e.row_ordinal).copied(),
        };
        Write {
            at,
            value,
            role: e.kind,
        }
    }
    pub fn finish(mut self, ctx: &Context, roster: Result<&Roster, RosterError>) -> History {
        let actors = ctx.actors();
        let claims = Claims::new(roster.ok());
        let mut graph = Graph::new(actors, &claims, &ctx.bindings);
        for e in &ctx.bindings {
            let write = self.write(e);
            if write.value.is_none() {
                self.refused.push(e.row_ordinal);
            }
            graph.insert(e, write, &mut self.tracks);
        }
        let mut records = self
            .tracks
            .into_iter()
            .map(|(id, track)| track.record(actors, &claims, &self.world, graph.replacing(id)))
            .collect::<Vec<_>>();
        records.sort_by_key(|r| r.lifetime.opening);
        self.refused.sort_unstable();
        History {
            records,
            refused: self.refused,
            roster_error: roster.err(),
        }
    }
}
