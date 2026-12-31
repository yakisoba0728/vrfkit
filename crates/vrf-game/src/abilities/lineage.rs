#![forbid(unsafe_code)]

//! Replay-local chains of owner and instigator writes. Relations retain
//! physical evidence, including failed, changed, and deferred claims.
mod capture;
mod graph;
mod world;
use super::Possession;
pub use crate::ownership::Source;
use crate::{
    RosterError,
    actors::Actors,
    classes,
    counters::Position,
    health::{Body, EvidenceKind},
};
pub(crate) use capture::Builder;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lifetime {
    pub actor: u32,
    pub opening: u64,
    pub path: Arc<str>,
    pub start_ms: u32,
    pub packet_id: u32,
    pub channel: u32,
    pub closing: Option<u64>,
    pub end_ms: Option<u32>,
    pub end_packet: Option<u32>,
}
impl Lifetime {
    pub(super) fn read(actors: &Actors, actor: u32, channel: u32) -> Option<Self> {
        let known = actors.get(actor)?;
        let stamp = known.opened;
        Some(Self {
            actor,
            opening: stamp.ordinal,
            path: known.class.clone(),
            start_ms: stamp.time,
            packet_id: stamp.packet,
            channel,
            closing: known.closed.map(|c| c.ordinal),
            end_ms: known.closed.map(|c| c.time),
            end_packet: known.closed.map(|c| c.packet),
        })
    }
    pub fn includes(&self, at: Position) -> bool {
        let source = at.source;
        (self.start_ms..=self.end_ms.unwrap_or(u32::MAX)).contains(&source.time_ms)
            && (self.packet_id..=self.end_packet.unwrap_or(u32::MAX)).contains(&source.packet_id)
    }
    pub fn class(&self) -> Option<&'static classes::Class> {
        classes::lookup(&self.path).filter(|c| c.ability.is_some())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub at: Position,
    pub role: EvidenceKind,
    pub value: Option<u32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub owner: Write,
    pub instigator: Write,
}
impl Pair {
    fn read(owner: Write, instigator: Write) -> Option<Self> {
        (owner.role == EvidenceKind::Owner
            && instigator.role == EvidenceKind::Instigator
            && owner.value.is_some()
            && owner.value == instigator.value
            && owner.at.field_row_ordinal < instigator.at.field_row_ordinal
            && owner.at.source == instigator.at.source)
            .then_some(Self { owner, instigator })
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    pub steps: Vec<Write>,
    pub body: Body,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Control {
    pub at: Position,
    pub proof: Possession,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub at: Position,
    pub primary: Branch,
    pub owner: Option<Branch>,
    pub corroboration: Vec<Branch>,
    pub possession: Option<Control>,
    pub changed_at: Option<Position>,
}
impl Observation {
    pub fn split(&self) -> bool {
        self.owner.as_ref().is_some_and(|b| {
            b.body.player_state_net_guid != self.primary.body.player_state_net_guid
        })
    }
    pub fn deferred(&self) -> bool {
        self.primary
            .steps
            .first()
            .is_some_and(|w| w.at.field_row_ordinal < self.at.field_row_ordinal)
    }
    pub fn player(&self) -> Option<u32> {
        (!self.split()).then_some(self.primary.body.player_state_net_guid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorldRole {
    Manager,
    Proxy,
    Arena,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Infrastructure {
    pub kind: WorldRole,
    pub at: Position,
    pub parent: u32,
    pub witnesses: Vec<Position>,
    pub members: Vec<u32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    Lifetime,
    Class,
    InvalidWrite,
    UnpairedReplacement,
    NoLivePath,
    NoInstigator,
    Cleared,
    Partial,
    StateConflict,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Role {
    Direct,
    Replacement,
    Controlled,
    Nested,
    Split,
    Infrastructure,
    Unresolved,
}

fn replaced(writes: &[Write], kind: EvidenceKind) -> bool {
    let mut targets = writes
        .iter()
        .filter(|w| w.role == kind)
        .filter_map(|w| w.value)
        .filter(|&v| v != 0);
    targets
        .next()
        .is_some_and(|first| targets.any(|id| id != first))
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub lifetime: Lifetime,
    pub references: Vec<Write>,
    pub ordinary_body: Option<u32>,
    pub observations: Vec<Observation>,
    pub pairs: Vec<Pair>,
    pub infrastructure: Option<Infrastructure>,
    pub refusal: Option<Refusal>,
}
impl Record {
    pub fn player(&self) -> Option<u32> {
        let first = self.observations.first()?.player()?;
        (self.refusal.is_none() && self.observations.iter().all(|v| v.player() == Some(first)))
            .then_some(first)
    }
    /// A later corroboration may add proof only while the primary branch
    /// remains continuous, with no gap between observations.
    pub fn first_control(&self) -> Option<&Control> {
        let mut rows = self.observations.iter();
        let mut current = rows.next()?;
        loop {
            if let Some(control) = &current.possession {
                return Some(control);
            }
            let next = rows.next()?;
            if current.primary != next.primary || current.changed_at != Some(next.at) {
                return None;
            }
            current = next;
        }
    }
    pub fn delayed_confirmation(&self) -> Option<&Control> {
        let first = self.observations.first()?;
        self.first_control()
            .filter(|v| !first.deferred() && v.at.field_row_ordinal > first.at.field_row_ordinal)
    }
    pub fn existing(&self) -> bool {
        let Some(first) = self.observations.first() else {
            return false;
        };
        let direct = first.primary.steps.len() == 1;
        let confirmed = first.possession.as_ref().is_some_and(|c| c.at == first.at);
        (direct || confirmed)
            && self.refusal.is_none()
            && !first.split()
            && !first.deferred()
            && self
                .ordinary_body
                .is_none_or(|id| id == first.primary.body.character_net_guid)
            && !replaced(&self.references, EvidenceKind::Owner)
            && !replaced(&self.references, EvidenceKind::Instigator)
    }
    pub fn role(&self) -> Role {
        if self.infrastructure.is_some() {
            return Role::Infrastructure;
        }
        let Some(start) = self.observations.first().filter(|_| self.refusal.is_none()) else {
            return Role::Unresolved;
        };
        if self.observations.iter().any(Observation::split) {
            Role::Split
        } else if replaced(&self.references, EvidenceKind::Instigator) {
            Role::Replacement
        } else if start.primary.steps.len() == 1 {
            Role::Direct
        } else if self.existing() {
            Role::Controlled
        } else {
            Role::Nested
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub records: Vec<Record>,
    pub refused: Vec<u64>,
    pub roster_error: Option<RosterError>,
}
impl History {
    pub fn for_actor(&self, actor: u32) -> Option<&Record> {
        self.records.iter().find(|r| r.lifetime.actor == actor)
    }
    pub fn for_player(&self, player: u32) -> impl Iterator<Item = &Observation> {
        self.records
            .iter()
            .flat_map(|r| &r.observations)
            .filter(move |o| o.primary.body.player_state_net_guid == player)
    }
    pub fn additional(&self) -> impl Iterator<Item = &Record> {
        self.records
            .iter()
            .filter(|r| r.ordinary_body.is_none() && r.player().is_some() && !r.existing())
    }
    pub fn splits(&self) -> impl Iterator<Item = &Observation> {
        self.records
            .iter()
            .flat_map(|r| &r.observations)
            .filter(|o| o.split())
    }
}
