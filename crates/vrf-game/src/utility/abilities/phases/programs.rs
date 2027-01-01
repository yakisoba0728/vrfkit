#![forbid(unsafe_code)]

//! Timer schedules and paired trap transitions, validated against the
//! exact component receiver and declaration of the enclosing actor.
mod command;
mod fold;
mod receivers;
use super::Issue;
use crate::{abilities::lineage::Lifetime, actors::Actors, classes, counters::Position};
use std::collections::BTreeMap;
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum TimerValue {
    Expiry(f32),
    Duration(f32),
    OmittedDuration,
    Stop,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Timer {
    pub at: Position,
    pub component: String,
    pub value: TimerValue,
    pub alias: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub expiry: Timer,
    pub duration: Option<Timer>,
    pub next_command: Option<Timer>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct SmokeProgram {
    pub lifetime: Lifetime,
    pub expand: Setting,
    pub active: Setting,
    pub telegraph: Option<Setting>,
    pub contract: Setting,
    pub destroy: Setting,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrapKind {
    State,
    Transition,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trap {
    pub at: Position,
    pub component: String,
    pub kind: TrapKind,
    pub alias: bool,
    pub code: u8,
    pub counterpart: Option<Position>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Timer,
    Trap,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub first: Position,
    pub field: Field,
    pub issue: Issue,
}
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub timers: Vec<Timer>,
    pub settings: Vec<Setting>,
    pub smokes: Vec<SmokeProgram>,
    pub traps: Vec<Trap>,
    pub refused: Vec<Refusal>,
}
impl History {
    pub fn timers_for(&self, actor: u32) -> impl Iterator<Item = &Timer> {
        self.timers
            .iter()
            .filter(move |v| v.at.source.actor_net_guid == actor)
    }
    pub fn smoke(&self, actor: u32) -> Option<&SmokeProgram> {
        self.smokes.iter().find(|v| v.lifetime.actor == actor)
    }
    pub fn confirmed_traps(&self) -> impl Iterator<Item = &Trap> {
        self.traps
            .iter()
            .filter(|v| v.kind == TrapKind::Transition && v.counterpart.is_some())
    }
}
#[derive(Default)]
pub(super) struct Collector {
    clocks: BTreeMap<(u32, u32), Position>,
    history: History,
}
impl Collector {
    pub fn observe(
        &mut self,
        actors: &Actors,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        ordinal: u64,
        version: &str,
    ) {
        let Some(field) = command::candidate(row) else {
            return;
        };
        let first = Position::new(row, ordinal);
        if let Err(issue) = self.accept(actors, schema, row, first, field, version) {
            self.history.refused.push(Refusal {
                first,
                issue,
                field,
            });
        }
    }
    fn accept(
        &mut self,
        actors: &Actors,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        at: Position,
        field: Field,
        version: &str,
    ) -> Result<(), Issue> {
        let id = row.actor_net_guid;
        let object = row.object_net_guid.ok_or(Issue::Owner)?;
        let Some((component, Some(outer))) = schema.guid(object) else {
            return Err(Issue::Owner);
        };
        let class = actors.class_at(row).ok_or(Issue::Receiver)?;
        if object == 0 || id == 0 || id == object || (object | id) % 2 != 0 || id != outer {
            return Err(Issue::Owner);
        }
        let key = (id, object);
        if self.clocks.get(&key).is_some_and(|p| !p.precedes(at)) {
            return Err(Issue::Clock);
        }
        self.clocks.insert(key, at);
        if classes::lookup(class).is_none_or(|c| c.ability.is_none()) {
            return Err(Issue::Receiver);
        }
        let (_, leaf) = class.rsplit_once('.').ok_or(Issue::Receiver)?;
        match field {
            Field::Timer => self
                .history
                .timers
                .push(command::timer(schema, row, at, leaf, component)?),
            Field::Trap => self
                .history
                .traps
                .push(command::trap(schema, row, at, leaf, component, version)?),
        }
        Ok(())
    }
    pub fn finish(mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) -> History {
        self.history
            .timers
            .retain(|v| actors.consistent(v.at.source));
        self.history
            .traps
            .retain(|v| actors.consistent(v.at.source));
        self.history.fold(actors, channels);
        self.history
    }
}
