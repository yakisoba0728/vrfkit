//! A live prefix and reverse dependencies. Observe each physical field once.
//! Role replacements cut the previous observation even within one packet.
use super::{world::World, *};
use crate::{
    ReplayRecords,
    gameplay::{
        Roster,
        classes::Agent,
        counters::declared,
        health::{Evidence, EvidenceValue},
        review::Context,
    },
    wire::health,
};
use EvidenceKind::{Instigator, Owner, SpawnedCharacter};
use std::collections::{BTreeMap, BTreeSet};

type Key = (u32, EvidenceKind);

fn candidate(path: &str) -> bool {
    if classes::lookup(path).is_some_and(|c| c.ability.is_some()) {
        return true;
    }
    let Some(rest) = path.strip_prefix("/Game/Characters/") else {
        return false;
    };
    let Some((agent, tail)) = rest.split_once('/') else {
        return false;
    };
    !agent.is_empty()
        && !agent.starts_with('_')
        && tail.split('/').all(|s| !s.is_empty())
        && tail.rsplit_once('/').is_some_and(|(prefix, _)| {
            prefix.split('/').any(|s| {
                s.eq_ignore_ascii_case("abilities")
                    || s.get(..8)
                        .is_some_and(|v| v.eq_ignore_ascii_case("ability_"))
            })
        })
}

fn nested(path: &str) -> bool {
    original(path).is_some()
        || matches!(
            path,
            "/Game/Characters/Guide/S0/Ability_X/Pawn_Guide_X_Pack.Pawn_Guide_X_Pack_C"
                | "/Game/Characters/Killjoy/S0/Ability_E/Pawn_Killjoy_E_Turret.Pawn_Killjoy_E_Turret_C"
                | "/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2.Pawn_Stealth_4_Decoy_V2_C"
        )
}

fn paired(a: Write, b: Write) -> bool {
    a.role == Owner
        && b.role == Instigator
        && a.value.is_some()
        && a.value == b.value
        && a.at.field_row_ordinal < b.at.field_row_ordinal
        && a.at.source == b.at.source
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    candidates: BTreeMap<u32, Lifetime>,
    world: World,
    statics: BTreeMap<u64, u32>,
    refused: Vec<u64>,
}

impl Builder {
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        for row in batch.actors {
            if row.event != "open" || !row.class_path.as_deref().is_some_and(candidate) {
                continue;
            }
            if let Some(life) = Lifetime::read(actors, row.actor_net_guid, row.channel_index) {
                self.candidates.entry(life.actor).or_insert(life);
            }
        }
        for (i, f) in batch.fields.iter().enumerate() {
            let id = f.actor_net_guid;
            let Some(life) = self.candidates.get(&id) else {
                continue;
            };
            let ordinal = first + i as u64;
            // The shared health reader deliberately rejects odd identifiers.
            // A sonar bolt can have a static attachment Owner, never a player.
            if f.object_net_guid.is_none()
                && f.handle == 11
                && f.value_i64().is_some_and(|n| n & 1 != 0)
                && actors.class_at(f) == Some(f.group_path.as_ref())
                && declared(batch.schema, f, 11, "Owner", 1022089157)
            {
                if let Ok(target) = health::field_guid(f) {
                    self.statics.insert(ordinal, target);
                }
            }
            if World::relevant(&life.path)
                && self
                    .world
                    .observe(actors, batch, i, Position::new(f, ordinal), version)
                    .is_none()
            {
                self.world.invalid.insert(id);
                self.refused.push(ordinal);
            }
        }
    }

    pub fn finish(self, context: &Context, roster: Result<&Roster, RosterError>) -> History {
        let claims = Claims::read(roster.as_ref().ok().copied());
        let mut history = Graph::new(context.actors(), claims, self).finish(&context.bindings);
        history.roster_error = roster.err();
        history
    }
}

#[derive(Default)]
pub(super) struct Claims {
    pub bodies: BTreeMap<u32, u32>,
    pub conflict: BTreeSet<u32>,
}

impl Claims {
    fn read(roster: Option<&Roster>) -> Self {
        let Some(r) = roster else {
            return Self::default();
        };
        let conflict: BTreeSet<_> = r.conflicts().collect();
        let mut bodies = BTreeMap::new();
        for p in r.players() {
            for &id in &p.character_net_guids {
                if !conflict.contains(&id) {
                    bodies.insert(id, p.player_state_net_guid);
                }
            }
        }
        Self { bodies, conflict }
    }

    fn ordinary(&self, refs: &[Write]) -> Option<u32> {
        if [Owner, Instigator].into_iter().any(|k| changes(refs, k)) {
            return None;
        }
        let mut body = None;
        for id in refs.iter().filter_map(|r| r.value) {
            if self.conflict.contains(&id) {
                return None;
            }
            if self.bodies.contains_key(&id) && body.replace(id).is_some_and(|a| a != id) {
                return None;
            }
        }
        body
    }
}

pub(super) struct Graph<'a> {
    actors: &'a Actors,
    prior: Prior<'a>,
    claims: Claims,
    builder: Builder,
    references: BTreeMap<u32, Vec<Write>>,
    current: BTreeMap<Key, Write>,
    reverse: BTreeMap<u32, BTreeSet<Key>>,
    replacing: BTreeSet<u32>,
    series: BTreeMap<u32, Vec<Observation>>,
}

impl<'a> Graph<'a> {
    pub fn new(actors: &'a Actors, claims: Claims, builder: Builder) -> Self {
        Self {
            actors,
            prior: Prior::new(actors),
            claims,
            builder,
            references: BTreeMap::new(),
            current: BTreeMap::new(),
            reverse: BTreeMap::new(),
            replacing: BTreeSet::new(),
            series: BTreeMap::new(),
        }
    }

    fn body(&self, actor: u32, at: Position) -> Option<Body> {
        Agent::from_character_class(&self.actors.get(actor)?.class)?;
        let body = self.prior.body(actor, at.source)?;
        (self.claims.bodies.get(&actor) == Some(&body.player_state_net_guid)).then_some(body)
    }

    fn control(&self, child: u32, branch: &Branch, at: Position) -> Option<Control> {
        let actor = match branch.steps.as_slice() {
            [_] => child,
            [step, _] => step.value?,
            _ => return None,
        };
        if self.claims.bodies.contains_key(&actor) || self.claims.conflict.contains(&actor) {
            return None;
        }
        let expected = original(&self.actors.get(actor)?.class)?;
        let (body, proof) =
            sources::controlled(self.actors, &self.prior, actor, at.source, expected)?;
        (body == branch.body && proof.shared_owner.controller_net_guid != child)
            .then_some(Control { at, proof })
    }

    fn edge(&self, actor: u32, role: EvidenceKind, at: Position) -> Option<Write> {
        let w = *self.current.get(&(actor, role))?;
        let target = w.value?;
        (target != 0
            && target & 1 == 0
            && w.at.field_row_ordinal <= at.field_row_ordinal
            && w.at.source.time_ms <= at.source.time_ms
            && w.at.source.packet_id <= at.source.packet_id
            && self.actors.get(target)?.active(at.source))
        .then_some(w)
    }

    fn branches(&self, actor: u32, at: Position, steps: &mut Vec<Write>, out: &mut Vec<Branch>) {
        for role in [Owner, Instigator] {
            if steps.is_empty() && role != Owner {
                continue;
            }
            let Some(w) = self.edge(actor, role, at) else {
                continue;
            };
            let Some(target) = w.value else { continue };
            if target == actor || steps.iter().any(|p| p.at.source.actor_net_guid == target) {
                continue;
            }
            steps.push(w);
            if let Some(body) = self.body(target, at) {
                out.push(Branch {
                    steps: steps.clone(),
                    body,
                });
            } else if steps.len() < 3
                && self
                    .actors
                    .get(target)
                    .and_then(|a| classes::lookup(&a.class))
                    .is_some_and(|c| c.ability.is_some())
            {
                self.branches(target, at, steps, out);
            }
            steps.pop();
        }
    }

    fn observe(&self, actor: u32, at: Position) -> Option<Observation> {
        self.builder.candidates.get(&actor)?.class()?;
        if !self.actors.get(actor)?.active(at.source) {
            return None;
        }
        let first = self.edge(actor, Instigator, at)?;
        let parent = first.value?;
        if parent == actor
            || self.replacing.contains(&actor)
                && !paired(*self.current.get(&(actor, Owner))?, first)
        {
            return None;
        }
        let primary = if let Some(body) = self.body(parent, at) {
            Branch {
                steps: vec![first],
                body,
            }
        } else {
            if !nested(&self.actors.get(parent)?.class) {
                return None;
            }
            let second = self.edge(parent, Instigator, at)?;
            let target = second.value?;
            if target == actor || target == parent {
                return None;
            }
            Branch {
                steps: vec![first, second],
                body: self.body(target, at)?,
            }
        };
        let mut owners = Vec::new();
        self.branches(actor, at, &mut Vec::new(), &mut owners);
        let owner = owners.iter().find(|b| b.steps.len() == 1).cloned();
        owners.retain(|b| b.body == primary.body);
        if primary.steps.len() == 2 && owners.is_empty() {
            return None;
        }
        let possession = self.control(actor, &primary, at);
        Some(Observation {
            at,
            primary,
            owner,
            corroboration: owners,
            possession,
            changed_at: None,
        })
    }

    fn refresh(&mut self, actor: u32, at: Position) {
        let current = self.observe(actor, at);
        let series = self.series.entry(actor).or_default();
        if let Some(prev) = series.last_mut().filter(|o| o.changed_at.is_none()) {
            if let Some(next) = &current {
                if next.primary == prev.primary
                    && next.owner == prev.owner
                    && next.corroboration == prev.corroboration
                {
                    if prev.possession.is_none() {
                        prev.possession.clone_from(&next.possession);
                    }
                    return;
                }
            }
            prev.changed_at = Some(at);
        }
        if let Some(obs) = current {
            series.push(obs);
        }
    }

    fn write(&self, e: &Evidence) -> Write {
        let value = match e.value {
            Some(EvidenceValue::Reference(id)) => Some(id),
            _ => self.builder.statics.get(&e.row_ordinal).copied(),
        };
        Write {
            at: Position {
                field_row_ordinal: e.row_ordinal,
                source: e.source,
            },
            role: e.kind,
            value,
        }
    }

    fn insert(&mut self, e: &'a Evidence) {
        let w = self.write(e);
        self.prior.insert(e);
        let actor = e.source.actor_net_guid;
        let key = (actor, e.kind);
        let old = self.current.insert(key, w).and_then(|v| v.value);
        if let Some(prior) = old.filter(|&id| id != 0) {
            if let Some(children) = self.reverse.get_mut(&prior) {
                children.remove(&key);
            }
        }
        if let Some(target) = w.value.filter(|&id| id != 0) {
            self.reverse.entry(target).or_default().insert(key);
        }
        if self.builder.candidates.contains_key(&actor) && matches!(e.kind, Owner | Instigator) {
            self.references.entry(actor).or_default().push(w);
        }
        if w.value.is_none() {
            self.builder.refused.push(e.row_ordinal);
        }
        let mut changed = BTreeSet::from([actor]);
        if e.kind == SpawnedCharacter {
            // An additional claimant can invalidate someone else's live proof.
            changed.extend([old, w.value].into_iter().flatten().filter(|&id| id != 0));
        }
        let mut frontier = changed.clone();
        // Up to three O/I edges and the final body-to-state reference.
        for _ in 0..4 {
            let mut next = BTreeSet::new();
            for target in frontier {
                if let Some(children) = self.reverse.get(&target) {
                    next.extend(
                        children
                            .iter()
                            .map(|&(id, _)| id)
                            .filter(|id| changed.insert(*id)),
                    );
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        for id in changed {
            if self.builder.candidates.contains_key(&id)
                && self.current.contains_key(&(id, Instigator))
                && self.actors.get(id).is_some_and(|a| a.active(w.at.source))
            {
                self.refresh(id, w.at);
            }
        }
    }

    fn record(&mut self, mut lifetime: Lifetime) -> Record {
        let id = lifetime.actor;
        let valid = if let Some(saved) = Lifetime::read(self.actors, id, lifetime.channel) {
            lifetime = saved;
            true
        } else {
            false
        };
        let references = self.references.remove(&id).unwrap_or_default();
        let observations = self.series.remove(&id).unwrap_or_default();
        let ordinary_body = valid.then(|| self.claims.ordinary(&references)).flatten();
        let pairs: Vec<_> = references
            .windows(2)
            .filter(|p| paired(p[0], p[1]))
            .map(|p| Pair {
                owner: p[0],
                instigator: p[1],
            })
            .collect();
        let infrastructure = self
            .builder
            .world
            .resolve(self.actors, &lifetime, &references);
        let positive = || {
            references
                .iter()
                .filter(|w| w.role == Instigator && w.value.is_some_and(|v| v != 0))
        };
        let refusal = if !valid {
            Some(Refusal::Lifetime)
        } else if lifetime.class().is_none() {
            Some(Refusal::Class)
        } else if references.iter().any(|w| w.value.is_none())
            || self.builder.world.invalid.contains(&id)
        {
            Some(Refusal::InvalidWrite)
        } else if self.replacing.contains(&id) && pairs.len() * 2 != references.len() {
            Some(Refusal::UnpairedReplacement)
        } else if observations.is_empty() && infrastructure.is_none() {
            Some(if positive().next().is_some() {
                Refusal::NoLivePath
            } else if references.iter().any(|w| w.role == Instigator) {
                Refusal::Cleared
            } else {
                Refusal::NoInstigator
            })
        } else if positive().any(|w| {
            !observations
                .iter()
                .any(|o| o.primary.steps.first() == Some(w))
        }) {
            Some(Refusal::Partial)
        } else if observations.windows(2).any(|v| {
            v[0].primary.body.player_state_net_guid != v[1].primary.body.player_state_net_guid
        }) {
            Some(Refusal::StateConflict)
        } else {
            None
        };
        Record {
            lifetime,
            references,
            ordinary_body,
            observations,
            pairs,
            infrastructure,
            refusal,
        }
    }

    pub fn finish(mut self, bindings: &'a [Evidence]) -> History {
        // Only select the paired replacement policy retrospectively.
        // No later role or body can enter an earlier witness.
        let mut first = BTreeMap::new();
        for e in bindings.iter().filter(|e| e.kind == Instigator) {
            if let Some(id) = self.write(e).value.filter(|&v| v != 0) {
                let actor = e.source.actor_net_guid;
                if *first.entry(actor).or_insert(id) != id {
                    self.replacing.insert(actor);
                }
            }
        }
        for e in bindings {
            self.insert(e);
        }
        let mut records: Vec<_> = std::mem::take(&mut self.builder.candidates)
            .into_values()
            .map(|life| self.record(life))
            .collect();
        records.sort_by_key(|r| r.lifetime.opening);
        self.builder.refused.sort_unstable();
        History {
            records,
            refused: self.builder.refused,
            roster_error: None,
        }
    }
}
