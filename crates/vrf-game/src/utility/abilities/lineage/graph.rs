#![forbid(unsafe_code)]

//! Keep the latest relation per actor and role. A reverse index limits
//! refreshes to ancestors affected by each observed write, up to four hops.
use super::{
    Actors, Body, Branch, Control, EvidenceKind, Observation, Pair, Position, Write,
    capture::Track, classes, replaced,
};
use crate::{
    Roster,
    classes::Agent,
    health::{Evidence, EvidenceValue, Prior},
    ownership,
};
use EvidenceKind::{Instigator, Owner, SpawnedCharacter};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Claims {
    bodies: BTreeMap<u32, u32>,
    conflicts: BTreeSet<u32>,
}
impl Claims {
    pub fn new(roster: Option<&Roster>) -> Self {
        let Some(roster) = roster else {
            return Self::default();
        };
        let conflicts = roster.conflicts().collect::<BTreeSet<_>>();
        let mut bodies = BTreeMap::new();
        for player in roster.players() {
            for &pawn in &player.character_net_guids {
                if !conflicts.contains(&pawn) {
                    bodies.insert(pawn, player.player_state_net_guid);
                }
            }
        }
        Self { bodies, conflicts }
    }
    pub fn ordinary(&self, writes: &[Write]) -> Option<u32> {
        if replaced(writes, Owner) || replaced(writes, Instigator) {
            return None;
        }
        let mut body = None;
        for target in writes.iter().filter_map(|w| w.value) {
            if self.conflicts.contains(&target) {
                return None;
            }
            if self.bodies.contains_key(&target) && *body.get_or_insert(target) != target {
                return None;
            }
        }
        body
    }
}

fn can_nest(class: &str) -> bool {
    ownership::original(class).is_some()
        || matches!(
            class,
            "/Game/Characters/Guide/S0/Ability_X/Pawn_Guide_X_Pack.Pawn_Guide_X_Pack_C"
                | "/Game/Characters/Killjoy/S0/Ability_E/Pawn_Killjoy_E_Turret.Pawn_Killjoy_E_Turret_C"
                | "/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2.Pawn_Stealth_4_Decoy_V2_C"
        )
}

type Edge = (u32, EvidenceKind);
pub(super) struct Graph<'a> {
    actors: &'a Actors,
    prior: Prior<'a>,
    claims: &'a Claims,
    latest: BTreeMap<Edge, Write>,
    children: BTreeMap<u32, BTreeSet<Edge>>,
    replaced: BTreeSet<u32>,
}
impl<'a> Graph<'a> {
    pub fn new(actors: &'a Actors, claims: &'a Claims, bindings: &[Evidence]) -> Self {
        let mut first = BTreeMap::new();
        let mut replaced = BTreeSet::new();
        for row in bindings.iter().filter(|e| e.kind == Instigator) {
            let Some(EvidenceValue::Reference(id)) = row.value else {
                continue;
            };
            let actor = row.source.actor_net_guid;
            if id != 0 && *first.entry(actor).or_insert(id) != id {
                replaced.insert(actor);
            }
        }
        Self {
            actors,
            claims,
            replaced,
            prior: Prior::new(actors),
            latest: BTreeMap::new(),
            children: BTreeMap::new(),
        }
    }
    pub fn replacing(&self, id: u32) -> bool {
        self.replaced.contains(&id)
    }

    pub fn insert(&mut self, e: &'a Evidence, write: Write, tracks: &mut BTreeMap<u32, Track>) {
        self.prior.insert(e);
        let actor = write.at.source.actor_net_guid;
        let edge = (actor, write.role);
        let old = self
            .latest
            .insert(edge, write)
            .and_then(|w| w.value)
            .filter(|&id| id != 0);
        let new = write.value.filter(|&id| id != 0);
        if let Some(rev) = old.and_then(|id| self.children.get_mut(&id)) {
            rev.remove(&edge);
        }
        if let Some(id) = new {
            self.children.entry(id).or_default().insert(edge);
        }
        if matches!(write.role, Owner | Instigator) {
            if let Some(t) = tracks.get_mut(&actor) {
                t.refs.push(write);
            }
        }
        let mut dirty = BTreeSet::from([actor]);
        if write.role == SpawnedCharacter {
            dirty.extend(old);
            dirty.extend(new);
        }
        let mut queue = dirty.iter().copied().collect::<Vec<_>>();
        let mut visited = 0;
        for _ in 0..4 {
            let limit = queue.len();
            for i in visited..limit {
                if let Some(children) = self.children.get(&queue[i]) {
                    for &(id, _) in children {
                        if dirty.insert(id) {
                            queue.push(id);
                        }
                    }
                }
            }
            if queue.len() == limit {
                break;
            }
            visited = limit;
        }
        for id in dirty {
            let Some(track) = tracks.get_mut(&id) else {
                continue;
            };
            if !self.latest.contains_key(&(id, Instigator))
                || !self
                    .actors
                    .get(id)
                    .is_some_and(|a| a.active(write.at.source))
            {
                continue;
            }
            let observation = track.life.class().and_then(|_| self.resolve(id, write.at));
            track.update(write.at, observation);
        }
    }

    fn body(&self, id: u32, at: Position) -> Option<Body> {
        Agent::from_character_class(&self.actors.get(id)?.class)?;
        let body = self.prior.body(id, at.source)?;
        (self.claims.bodies.get(&id) == Some(&body.player_state_net_guid)).then_some(body)
    }

    fn edge(&self, id: u32, role: EvidenceKind, at: Position) -> Option<(Write, u32)> {
        let write = *self.latest.get(&(id, role))?;
        let target = write.value?;
        if target == 0
            || target % 2 != 0
            || write.at.field_row_ordinal > at.field_row_ordinal
            || write.at.source.time_ms > at.source.time_ms
            || write.at.source.packet_id > at.source.packet_id
            || !self.actors.get(target)?.active(at.source)
        {
            return None;
        }
        Some((write, target))
    }

    fn primary(&self, actor: u32, at: Position) -> Option<Branch> {
        let (first, parent) = self.edge(actor, Instigator, at)?;
        if parent == actor {
            return None;
        }
        if self.replacing(actor) {
            Pair::read(*self.latest.get(&(actor, Owner))?, first)?;
        }
        if let Some(body) = self.body(parent, at) {
            return Some(Branch {
                steps: vec![first],
                body,
            });
        }
        if !can_nest(&self.actors.get(parent)?.class) {
            return None;
        }
        let (second, target) = self.edge(parent, Instigator, at)?;
        if target == actor || target == parent {
            return None;
        }
        Some(Branch {
            body: self.body(target, at)?,
            steps: vec![first, second],
        })
    }
    fn owners(&self, actor: u32, at: Position, path: &mut Vec<Write>, matches: &mut Vec<Branch>) {
        let roles: &[EvidenceKind] = if path.is_empty() {
            &[Owner]
        } else {
            &[Owner, Instigator]
        };
        for &role in roles {
            let Some((row, target)) = self.edge(actor, role, at) else {
                continue;
            };
            if target == actor || path.iter().any(|p| p.at.source.actor_net_guid == target) {
                continue;
            }
            path.push(row);
            if let Some(body) = self.body(target, at) {
                matches.push(Branch {
                    body,
                    steps: path.clone(),
                });
            } else if path.len() < 3
                && self
                    .actors
                    .get(target)
                    .and_then(|a| classes::lookup(&a.class))
                    .is_some_and(|c| c.ability.is_some())
            {
                self.owners(target, at, path, matches);
            }
            path.pop();
        }
    }
    fn control(&self, child: u32, path: &Branch, at: Position) -> Option<Control> {
        let id = match path.steps.as_slice() {
            [_] => child,
            [first, _] => first.value?,
            _ => return None,
        };
        if self.claims.bodies.contains_key(&id) || self.claims.conflicts.contains(&id) {
            return None;
        }
        let original = ownership::original(&self.actors.get(id)?.class)?;
        let (body, proof) =
            ownership::controlled(self.actors, &self.prior, id, at.source, original)?;
        (body == path.body && child != proof.shared_owner.controller_net_guid)
            .then_some(Control { at, proof })
    }
    fn resolve(&self, actor: u32, at: Position) -> Option<Observation> {
        let primary = self.primary(actor, at)?;
        let mut corroboration = Vec::new();
        self.owners(actor, at, &mut Vec::new(), &mut corroboration);
        let owner = corroboration.iter().find(|b| b.steps.len() == 1).cloned();
        corroboration.retain(|path| path.body == primary.body);
        if primary.steps.len() == 2 && corroboration.is_empty() {
            return None;
        }
        let possession = self.control(actor, &primary, at);
        Some(Observation {
            at,
            primary,
            owner,
            corroboration,
            possession,
            changed_at: None,
        })
    }
}
