//! Explicit synchronized timer requests and trap observations from phase
//! evidence. The expiry clock is independent of replay time. Preserving a
//! planned duration makes no claim about visibility, hearing or damage.
mod command;
mod fold;
mod receivers;

use super::Issue;
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{abilities::lineage::Lifetime, actors::Actors, classes, counters::Position},
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum TimerValue {
    /// Absolute expiry on the timer's own net clock, in seconds.
    Expiry(f32),
    /// A positive length in seconds.
    Duration(f32),
    /// No duration argument in this particular request.
    OmittedDuration,
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Timer {
    pub at: Position,
    pub component: String,
    pub value: TimerValue,
    /// True for a checked component alias carrying an entire RPC envelope.
    pub alias: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub expiry: Timer,
    /// A prior, unconsumed setting on the same component.
    pub duration: Option<Timer>,
    /// A later explicit stop or replacement expiry. No inferred deadline.
    pub next_command: Option<Timer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SmokeProgram {
    pub lifetime: Lifetime,
    pub expand: Setting,
    pub active: Setting,
    /// The Rift decoy's four-role program has no telegraph component.
    pub telegraph: Option<Setting>,
    pub contract: Setting,
    pub destroy: Setting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrapKind {
    State,
    Transition,
}

/// A transition request and a replicated state can corroborate one another.
/// Codes are receiver-specific. No generic armed or triggered state follows.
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

    #[must_use]
    pub fn smoke(&self, actor: u32) -> Option<&SmokeProgram> {
        self.smokes.iter().find(|p| p.lifetime.actor == actor)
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
        f: &FieldRecord,
        ordinal: u64,
        version: &str,
    ) {
        let Some(field) = command::candidate(f) else {
            return;
        };
        let at = Position::new(f, ordinal);
        if let Err(issue) = self.read(actors, schema, f, at, field, version) {
            self.history.refused.push(Refusal {
                first: at,
                field,
                issue,
            });
        }
    }

    fn read(
        &mut self,
        actors: &Actors,
        schema: PacketSchema<'_>,
        f: &FieldRecord,
        at: Position,
        field: Field,
        version: &str,
    ) -> Result<(), Issue> {
        let actor = f.actor_net_guid;
        let obj = f.object_net_guid.ok_or(Issue::Owner)?;
        let Some((component, Some(outer))) = schema.guid(obj) else {
            return Err(Issue::Owner);
        };
        let class = actors.class_at(f).ok_or(Issue::Receiver)?;
        if obj == 0
            || obj & 1 != 0
            || obj == actor
            || outer != actor
            || actor == 0
            || actor & 1 != 0
        {
            return Err(Issue::Owner);
        }
        let key = (actor, obj);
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
                .push(command::timer(schema, f, at, leaf, component)?),
            Field::Trap => self
                .history
                .traps
                .push(command::trap(schema, f, at, leaf, component, version)?),
        }
        Ok(())
    }

    pub fn finish(mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) -> History {
        let h = &mut self.history;
        h.timers.retain(|v| actors.consistent(v.at.source));
        h.traps.retain(|v| actors.consistent(v.at.source));
        h.fold(actors, channels);
        self.history
    }
}
