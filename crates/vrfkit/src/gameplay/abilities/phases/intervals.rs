//! Pair only the two screen flags from the same packet. The owning
//! machine can confirm later in that millisecond. Alarmbot IsArmed is
//! a separate detection observation, never a burrowed endpoint.
use super::{
    Field, History, Issue, LoopKind, Reading, Refusal, Value,
    capture::{CLOUD_ITEM, GRENADE, SCREEN_ITEM},
};
use crate::gameplay::{abilities::lineage::Lifetime, actors::Actors, counters::Position};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Role {
    Screen,
    Burrowed,
    Cloud,
    Draining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Censor {
    Closed,
    StreamEnd,
    Invalidated,
    Clock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Transition {
    pub at: Position,
    pub role: Role,
    pub on: bool,
    /// Paired actor-component write in the same packet.
    pub component: Option<Position>,
    /// Owner's primary machine, possibly a later row in the same millisecond.
    pub primary: Option<Position>,
    /// Index into [`History::loops`] for the independent command witness.
    pub loop_index: Option<usize>,
}

impl Transition {
    fn new(at: Position, role: Role, on: bool) -> Self {
        Self {
            at,
            role,
            on,
            component: None,
            primary: None,
            loop_index: None,
        }
    }
    /// Last observation needed for the attached flag and machine witnesses.
    #[must_use]
    pub fn known_at(self) -> Position {
        [self.component, self.primary]
            .into_iter()
            .flatten()
            .fold(self.at, |a, b| {
                if b.field_row_ordinal > a.field_row_ordinal {
                    b
                } else {
                    a
                }
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Span {
    pub lifetime: Lifetime,
    pub role: Role,
    pub first: Transition,
    pub end: Option<Transition>,
    /// The first true after an unknown baseline is an initial observation.
    pub initial: bool,
    pub censored: Option<Censor>,
}

impl Span {
    #[must_use]
    pub fn duration_ms(&self) -> Option<u32> {
        self.end?
            .at
            .source
            .time_ms
            .checked_sub(self.first.at.source.time_ms)
    }
    #[must_use]
    pub fn same_loop(&self) -> bool {
        self.first.loop_index.is_some()
            && self.first.loop_index == self.end.and_then(|e| e.loop_index)
    }
}

type ByPacket = BTreeMap<(u32, u32, u32), Vec<Reading>>;
type ByTime<T> = BTreeMap<(u32, u32), Vec<T>>;

#[derive(Default)]
struct Index {
    owner: BTreeMap<u32, Vec<(Position, Option<u32>)>>,
    states: ByTime<(Position, Option<Value>)>,
    managers: ByPacket,
    components: ByPacket,
    plays: ByTime<(usize, Position)>,
    stops: ByTime<(usize, Position)>,
    cloud: BTreeMap<u32, Vec<usize>>,
}

fn packet(at: Position) -> (u32, u32, u32) {
    let s = at.source;
    (s.actor_net_guid, s.time_ms, s.packet_id)
}

impl Index {
    fn new(h: &History) -> Self {
        let mut x = Self::default();
        for &r in &h.readings {
            let at = r.at;
            let id = at.source.actor_net_guid;
            match (r.field, r.value) {
                (Field::Owner, Value::Owner(v)) => {
                    x.owner.entry(id).or_default().push((at, Some(v)))
                }
                (Field::CurrentState, v) => x
                    .states
                    .entry((id, at.source.time_ms))
                    .or_default()
                    .push((at, Some(v))),
                (Field::WallActivated, _) => x.managers.entry(packet(at)).or_default().push(r),
                (Field::IsActivated, _) => x.components.entry(packet(at)).or_default().push(r),
                _ => {}
            }
        }
        for r in &h.refused {
            let at = r.first;
            let id = at.source.actor_net_guid;
            match r.field {
                Field::Owner => x.owner.entry(id).or_default().push((at, None)),
                Field::CurrentState => x
                    .states
                    .entry((id, at.source.time_ms))
                    .or_default()
                    .push((at, None)),
                _ => {}
            }
        }
        for list in x.owner.values_mut() {
            list.sort_by_key(|(p, _)| p.field_row_ordinal);
        }
        for (i, e) in h.loops.iter().enumerate() {
            let p = e.anchor.first;
            let actor = p.source.actor_net_guid;
            match e.kind {
                LoopKind::StealthArmed => {
                    x.plays
                        .entry((actor, p.source.time_ms))
                        .or_default()
                        .push((i, p));
                    if let Some(stop) = e.stop {
                        x.stops
                            .entry((actor, stop.at.source.time_ms))
                            .or_default()
                            .push((i, stop.at));
                    }
                }
                LoopKind::PoisonCloud => x.cloud.entry(actor).or_default().push(i),
                _ => {}
            }
        }
        x
    }

    fn paired(&self, r: &Reading) -> Option<Position> {
        let k = packet(r.at);
        let [_] = self.managers.get(&k)?.as_slice() else {
            return None;
        };
        let [other] = self.components.get(&k)?.as_slice() else {
            return None;
        };
        (r.value == other.value && r.at.precedes(other.at)).then_some(other.at)
    }

    fn primary(&self, actors: &Actors, at: Position, on: bool, via: &[&str]) -> Option<Position> {
        let mut id = at.source.actor_net_guid;
        for &expected in via {
            let writes = self.owner.get(&id)?;
            let last = writes.iter().rev().find(|(p, _)| p.precedes(at))?;
            id = last.1?;
            let actor = actors.get(id)?;
            if !actor.active(at.source) || actor.class.as_ref() != expected {
                return None;
            }
        }
        let [(p, Some(v))] = self.states.get(&(id, at.source.time_ms))?.as_slice() else {
            return None;
        };
        let want = if on {
            Value::DelayBeforeFuelDrain
        } else {
            Value::DeactivateCooldown
        };
        (*v == want).then_some(*p)
    }

    fn cue(&self, at: Position, on: bool) -> Option<usize> {
        let options = if on { &self.plays } else { &self.stops };
        let [(i, p)] = options
            .get(&(at.source.actor_net_guid, at.source.time_ms))?
            .as_slice()
        else {
            return None;
        };
        p.precedes(at).then_some(*i)
    }

    fn destroy(&self, at: Position, h: &History) -> Option<usize> {
        let [i] = self.cloud.get(&at.source.actor_net_guid)?.as_slice() else {
            return None;
        };
        let e = &h.loops[*i];
        let p = e.stop?.at;
        (e.anchor.first.precedes(at) && at.precedes(p) && p.source.time_ms == at.source.time_ms)
            .then_some(*i)
    }
}

impl History {
    pub fn intervals(&self, role: Role) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(move |s| s.role == role)
    }
    /// Only complete intervals can establish an interior observation.
    pub fn observed(&self, actor: u32, row: u64) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(move |s| {
            s.lifetime.actor == actor
                && s.first.at.field_row_ordinal <= row
                && s.end.is_some_and(|e| row < e.at.field_row_ordinal)
        })
    }

    /// Complete intervals containing a replay time, including the opening
    /// millisecond and excluding the closing one. Use [`Self::observed`] for
    /// ordered writes within the same millisecond.
    pub fn active_at(&self, actor: u32, time_ms: u32) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(move |s| {
            s.lifetime.actor == actor
                && s.first.at.source.time_ms <= time_ms
                && s.end.is_some_and(|e| time_ms < e.at.source.time_ms)
        })
    }

    pub(super) fn fold(&mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) {
        let x = Index::new(self);
        for (i, e) in self.loops.iter().enumerate() {
            if e.kind != LoopKind::PoisonCloud {
                continue;
            }
            let mut t = Transition::new(e.anchor.first, Role::Cloud, true);
            t.primary = x.primary(actors, t.at, true, &[GRENADE, CLOUD_ITEM]);
            t.loop_index = Some(i);
            self.transitions.push(t);
        }
        for r in &self.readings {
            let p = r.at;
            let t = match (r.field, r.value) {
                (Field::WallActivated, Value::Flag(on)) => {
                    let Some(pair) = x.paired(r) else {
                        self.refused.push(Refusal {
                            first: p,
                            field: r.field,
                            issue: Issue::ScreenPair,
                        });
                        continue;
                    };
                    let mut t = Transition::new(p, Role::Screen, on);
                    t.component = Some(pair);
                    t.primary = x.primary(actors, p, on, &[SCREEN_ITEM]);
                    t
                }
                (Field::DestroySmoke, Value::Command) => {
                    let mut t = Transition::new(p, Role::Cloud, false);
                    t.primary = x.primary(actors, p, false, &[GRENADE, CLOUD_ITEM]);
                    t.loop_index = x.destroy(p, self);
                    t
                }
                (Field::IsBurrowed, Value::Flag(on)) => {
                    let mut t = Transition::new(p, Role::Burrowed, on);
                    t.loop_index = x.cue(p, on);
                    t
                }
                (Field::IsFuelDraining, Value::Flag(on)) => Transition::new(p, Role::Draining, on),
                _ => continue,
            };
            self.transitions.push(t);
        }
        self.refused.sort_by_key(|r| r.first.field_row_ordinal);
        self.transitions.sort_by_key(|e| e.at.field_row_ordinal);
        self.spans = fold(&self.transitions, &self.refused, actors, channels);
    }
}

fn fold(
    transitions: &[Transition],
    refused: &[Refusal],
    actors: &Actors,
    channels: &BTreeMap<u32, u32>,
) -> Vec<Span> {
    let mut actions: Vec<_> = transitions
        .iter()
        .map(|&t| (t.at, t.role, Some(t)))
        .collect();
    actions.extend(refused.iter().filter_map(|r| {
        let role = match r.field {
            Field::WallActivated | Field::IsActivated => Role::Screen,
            Field::IsBurrowed => Role::Burrowed,
            Field::DestroySmoke => Role::Cloud,
            Field::IsFuelDraining => Role::Draining,
            _ => return None,
        };
        Some((r.first, role, None))
    }));
    actions.sort_by_key(|(p, _, _)| p.field_row_ordinal);
    let mut known = BTreeSet::new();
    let mut seeds = BTreeMap::new();
    let mut spans = Vec::new();
    for (at, role, t) in actions {
        let actor = at.source.actor_net_guid;
        let component = if role == Role::Draining {
            at.source.object_net_guid
        } else {
            None
        };
        let key = (actor, role, component);
        if let Some(start) = t.filter(|v| v.on) {
            seeds.entry(key).or_insert((start, !known.contains(&key)));
        } else if let Some((first, initial)) = seeds.remove(&key) {
            let Some(lifetime) = channels
                .get(&actor)
                .and_then(|ch| Lifetime::read(actors, actor, *ch))
            else {
                continue;
            };
            let reason = if !first.at.precedes(at) {
                Some(Censor::Clock)
            } else if t.is_none() {
                Some(Censor::Invalidated)
            } else {
                None
            };
            spans.push(Span {
                lifetime,
                role,
                first,
                end: t.filter(|_| reason.is_none()),
                initial,
                censored: reason,
            });
        }
        if t.is_some() {
            known.insert(key);
        } else {
            known.remove(&key);
        }
    }
    for ((actor, role, _), (first, initial)) in seeds {
        let Some(lifetime) = channels
            .get(&actor)
            .and_then(|ch| Lifetime::read(actors, actor, *ch))
        else {
            continue;
        };
        let reason = if lifetime.closing.is_some() {
            Censor::Closed
        } else {
            Censor::StreamEnd
        };
        spans.push(Span {
            lifetime,
            role,
            first,
            end: None,
            initial,
            censored: Some(reason),
        });
    }
    spans.sort_by_key(|s| s.first.at.field_row_ordinal);
    spans
}
