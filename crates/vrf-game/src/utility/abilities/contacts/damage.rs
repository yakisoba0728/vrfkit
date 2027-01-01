#![forbid(unsafe_code)]

//! Damage calls with a measured ability causer. Attribution is independent
//! of timing so a later opening cannot turn into an in-lifetime hit.
mod capture;
mod placed;
use super::Lifetime;
use crate::{classes, counters::Position};
pub(crate) use capture::Builder;
use std::sync::Arc;
use vrf_decode::{
    FVector,
    wire::{self, health::Change},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Timing {
    InLifetime,
    LaterOpen,
    Closed,
    Conflict,
}
impl Timing {
    fn at(life: &Lifetime, at: Position) -> Self {
        let event = at.source;
        if life.includes(at) {
            return Self::InLifetime;
        }
        if event.packet_id < life.packet_id && event.time_ms <= life.start_ms {
            return Self::LaterOpen;
        }
        match (life.end_packet, life.end_ms) {
            (Some(packet), Some(t)) if event.packet_id > packet && event.time_ms >= t => {
                Self::Closed
            }
            _ => Self::Conflict,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub change: Change,
    pub name: Option<Arc<str>>,
    pub outer: Option<u32>,
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Hit {
    pub at: Position,
    pub last_row: u64,
    pub receiver_opening: u64,
    pub receiver_class: Option<Arc<str>>,
    pub causer: Lifetime,
    pub timing: Timing,
    pub origin: FVector,
    pub impact: Option<FVector>,
    pub taken: f32,
    pub dealt: f32,
    pub timestamp: f32,
    pub character: u32,
    pub instigator: u32,
    pub pawn: u32,
    pub player_state: u32,
    pub killed: bool,
    pub changes: Option<Vec<Section>>,
}
impl Hit {
    pub fn projectile(&self) -> bool {
        self.causer
            .class()
            .is_some_and(|c| c.category == classes::Category::Projectile)
    }
    pub fn in_lifetime(&self) -> bool {
        self.timing == Timing::InLifetime
    }
    pub fn delta(&self) -> Option<f64> {
        self.changes
            .as_ref()
            .map(|v| v.iter().map(|s| f64::from(s.change.delta_life)).sum())
    }
    pub fn health_decreased(&self) -> bool {
        self.changes.iter().flatten().any(|s| {
            s.outer == Some(self.at.source.actor_net_guid)
                && s.name.as_deref() == Some("HealthDamageSection")
                && s.change.delta_life < 0.
        })
    }
    pub fn character_hit(&self) -> bool {
        self.in_lifetime()
            && self.character == self.at.source.actor_net_guid
            && self.taken > 0.
            && self.timestamp > 0.
            && self
                .receiver_class
                .as_deref()
                .and_then(classes::Agent::from_character_class)
                .is_some()
            && self.delta().is_some_and(|v| v < 0.)
    }
}
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Issue {
    Wire(wire::Error),
    Receiver,
    CauserConflict,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub first: Position,
    pub last_row: u64,
    pub reason: Issue,
}
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub layout_supported: bool,
    pub hits: Vec<Hit>,
    pub refused: Vec<Refusal>,
    pub other_causers: u64,
}
impl History {
    fn live(&self) -> impl Iterator<Item = &Hit> {
        self.hits.iter().filter(|h| h.in_lifetime())
    }
    pub fn for_causer(&self, actor: u32) -> impl Iterator<Item = &Hit> {
        self.live().filter(move |h| h.causer.actor == actor)
    }
    pub fn for_receiver(&self, actor: u32) -> impl Iterator<Item = &Hit> {
        self.live()
            .filter(move |h| h.at.source.actor_net_guid == actor)
    }
    pub fn projectiles(&self) -> impl Iterator<Item = &Hit> {
        self.live().filter(|h| h.projectile())
    }
    pub fn character_hits(&self) -> impl Iterator<Item = &Hit> {
        self.hits.iter().filter(|h| h.character_hit())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("missing ability damage routes")]
    MissingWire,
    #[error("inconsistent ability damage observations")]
    Incomplete,
}
