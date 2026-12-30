#![forbid(unsafe_code)]

//! Phase changes are dated at the main reading. The last corroborating
//! row is tracked separately so a caller can inspect when the change was known.
mod witnesses;
use super::{Field, History, Issue, LoopKind, Refusal, Value};
use crate::{abilities::lineage::Lifetime, actors::Actors, counters::Position};
use std::collections::BTreeMap;
use witnesses::Witnesses;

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
    pub component: Option<Position>,
    pub primary: Option<Position>,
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
    pub fn known_at(self) -> Position {
        let mut last = self.at;
        for at in [self.component, self.primary].into_iter().flatten() {
            if at.field_row_ordinal > last.field_row_ordinal {
                last = at;
            }
        }
        last
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Span {
    pub lifetime: Lifetime,
    pub role: Role,
    pub first: Transition,
    pub end: Option<Transition>,
    pub initial: bool,
    pub censored: Option<Censor>,
}
impl Span {
    pub fn duration_ms(&self) -> Option<u32> {
        self.end?
            .at
            .source
            .time_ms
            .checked_sub(self.first.at.source.time_ms)
    }
    pub fn same_loop(&self) -> bool {
        self.first.loop_index.is_some()
            && self.first.loop_index == self.end.and_then(|t| t.loop_index)
    }
}
impl History {
    pub fn intervals(&self, role: Role) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(move |s| s.role == role)
    }
    pub fn observed(&self, actor: u32, row: u64) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(move |s| {
            s.lifetime.actor == actor
                && s.first.at.field_row_ordinal <= row
                && s.end.is_some_and(|end| row < end.at.field_row_ordinal)
        })
    }
    pub fn active_at(&self, actor: u32, time_ms: u32) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(move |s| {
            s.lifetime.actor == actor
                && s.first.at.source.time_ms <= time_ms
                && s.end.is_some_and(|end| time_ms < end.at.source.time_ms)
        })
    }
    pub(super) fn fold(&mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) {
        let joins = Witnesses::read(self);
        for (i, cue) in self.loops.iter().enumerate() {
            if cue.kind == LoopKind::PoisonCloud {
                let mut t = Transition::new(cue.anchor.first, Role::Cloud, true);
                t.primary = joins.primary(actors, t);
                t.loop_index = Some(i);
                self.transitions.push(t);
            }
        }
        for reading in &self.readings {
            let at = reading.at;
            let mut t = match (reading.field, reading.value) {
                (Field::WallActivated, Value::Flag(on)) => {
                    let Some(component) = joins.pair(reading) else {
                        self.refused.push(Refusal {
                            first: at,
                            field: reading.field,
                            issue: Issue::ScreenPair,
                        });
                        continue;
                    };
                    let mut t = Transition::new(at, Role::Screen, on);
                    t.component = Some(component);
                    t
                }
                (Field::DestroySmoke, Value::Command) => {
                    let mut t = Transition::new(at, Role::Cloud, false);
                    t.loop_index = joins.destroy(at, self);
                    t
                }
                (Field::IsBurrowed, Value::Flag(on)) => {
                    let mut t = Transition::new(at, Role::Burrowed, on);
                    t.loop_index = joins.cue(at, on);
                    t
                }
                (Field::IsFuelDraining, Value::Flag(on)) => Transition::new(at, Role::Draining, on),
                _ => continue,
            };
            t.primary = joins.primary(actors, t);
            self.transitions.push(t);
        }
        self.refused.sort_by_key(|r| r.first.field_row_ordinal);
        self.transitions.sort_by_key(|t| t.at.field_row_ordinal);
        self.spans = spans(&self.transitions, &self.refused, actors, channels);
    }
}
impl Refusal {
    fn interrupt(&self) -> Option<(Position, Role, Option<Transition>)> {
        let role = match self.field {
            Field::WallActivated | Field::IsActivated => Role::Screen,
            Field::IsBurrowed => Role::Burrowed,
            Field::DestroySmoke => Role::Cloud,
            Field::IsFuelDraining => Role::Draining,
            _ => return None,
        };
        Some((self.first, role, None))
    }
}
#[derive(Default)]
struct State {
    known: bool,
    open: Option<(Transition, bool)>,
}
fn spans(
    changes: &[Transition],
    errors: &[Refusal],
    actors: &Actors,
    channels: &BTreeMap<u32, u32>,
) -> Vec<Span> {
    let lifetime = |actor| Lifetime::read(actors, actor, *channels.get(&actor)?);
    let mut stream = changes
        .iter()
        .map(|&t| (t.at, t.role, Some(t)))
        .chain(errors.iter().filter_map(Refusal::interrupt))
        .collect::<Vec<_>>();
    stream.sort_by_key(|(pos, _, _)| pos.field_row_ordinal);
    let mut states = BTreeMap::<_, State>::new();
    let mut history = Vec::new();
    for (at, role, change) in stream {
        let actor = at.source.actor_net_guid;
        let object = if role == Role::Draining {
            at.source.object_net_guid
        } else {
            None
        };
        let state = states.entry((actor, role, object)).or_default();
        if let Some(start) = change.filter(|v| v.on) {
            state.open.get_or_insert((start, !state.known));
        } else if let Some((first, initial)) = state.open.take() {
            let Some(lifetime) = lifetime(actor) else {
                continue;
            };
            let censored = if !first.at.precedes(at) {
                Some(Censor::Clock)
            } else if change.is_none() {
                Some(Censor::Invalidated)
            } else {
                None
            };
            history.push(Span {
                lifetime,
                role,
                first,
                initial,
                censored,
                end: change.filter(|_| censored.is_none()),
            });
        }
        state.known = change.is_some();
    }
    for ((actor, role, _), state) in states {
        let Some((first, initial)) = state.open else {
            continue;
        };
        let Some(lifetime) = lifetime(actor) else {
            continue;
        };
        let reason = if lifetime.closing.is_some() {
            Censor::Closed
        } else {
            Censor::StreamEnd
        };
        history.push(Span {
            lifetime,
            role,
            first,
            initial,
            end: None,
            censored: Some(reason),
        });
    }
    history.sort_by_key(|v| v.first.at.field_row_ordinal);
    history
}
