//! Explicit ability-caused damage in physical order. Select
//! [`crate::gameplay::review::Selection::ability_damage`] independently of
//! projectile motion. Each target is a separate notification. Neither an
//! origin nor a Point impact is used as a projectile contact coordinate.
mod capture;
mod placed;
#[cfg(test)]
mod tests;

use super::Lifetime;
use crate::{
    gameplay::{classes, counters::Position},
    wire::{
        self,
        health::{Change, FVector},
    },
};
pub(in crate::gameplay) use capture::Builder;
use std::sync::Arc;

/// Relation of the call to a verified ability actor generation. A later open
/// is useful for diagnosis but cannot supply a past physical causer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Timing {
    InLifetime,
    LaterOpen,
    Closed,
    Conflict,
}

impl Timing {
    fn at(causer: &Lifetime, at: Position) -> Self {
        let s = at.source;
        if causer.includes(at) {
            Self::InLifetime
        } else if causer.packet_id > s.packet_id && causer.start_ms >= s.time_ms {
            Self::LaterOpen
        } else if causer.end_packet.is_some_and(|v| v < s.packet_id)
            && causer.end_ms.is_some_and(|v| v <= s.time_ms)
        {
            Self::Closed
        } else {
            Self::Conflict
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub change: Change,
    /// Exact registration under the packet schema, if available.
    pub name: Option<Arc<str>>,
    pub outer: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Hit {
    /// First field of the complete invocation. The actor is the receiver.
    pub at: Position,
    /// Inclusive, including expanded child fields.
    pub last_row: u64,
    pub receiver_opening: u64,
    /// Placed receivers can have no class in the actor table.
    pub receiver_class: Option<Arc<str>>,
    pub causer: Lifetime,
    pub timing: Timing,
    pub origin: FVector,
    /// Base omits the field. A Point's zero vector is retained verbatim.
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
    #[must_use]
    pub fn projectile(&self) -> bool {
        self.causer
            .class()
            .is_some_and(|c| c.category == classes::Category::Projectile)
    }

    #[must_use]
    pub fn in_lifetime(&self) -> bool {
        self.timing == Timing::InLifetime
    }

    /// Signed section sum. An absent array remains unknown.
    #[must_use]
    pub fn delta(&self) -> Option<f64> {
        Some(
            self.changes
                .as_ref()?
                .iter()
                .map(|v| f64::from(v.change.delta_life))
                .sum(),
        )
    }

    /// An explicit decrement on this receiver's registered health section.
    #[must_use]
    pub fn health_decreased(&self) -> bool {
        self.changes.iter().flatten().any(|v| {
            v.change.delta_life < 0.
                && v.name.as_deref() == Some("HealthDamageSection")
                && v.outer == Some(self.at.source.actor_net_guid)
        })
    }

    /// Positive damage with a net decrement on a live ordinary character.
    /// An instigator, credit or equipped weapon requires independent evidence.
    #[must_use]
    pub fn character_hit(&self) -> bool {
        self.in_lifetime()
            && self
                .receiver_class
                .as_deref()
                .and_then(classes::Agent::from_character_class)
                .is_some()
            && self.character == self.at.source.actor_net_guid
            && self.taken > 0.
            && self.timestamp > 0.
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
    /// False when this branch has no measured Base or Point damage layout.
    pub layout_supported: bool,
    /// Includes unverified timing so callers can audit the candidate set.
    pub hits: Vec<Hit>,
    pub refused: Vec<Refusal>,
    /// Complete calls without an explicit ability actor as causer.
    pub other_causers: u64,
}

impl History {
    pub fn for_causer(&self, actor: u32) -> impl Iterator<Item = &Hit> {
        self.hits
            .iter()
            .filter(move |h| h.in_lifetime() && h.causer.actor == actor)
    }

    pub fn for_receiver(&self, actor: u32) -> impl Iterator<Item = &Hit> {
        self.hits
            .iter()
            .filter(move |h| h.in_lifetime() && h.at.source.actor_net_guid == actor)
    }

    pub fn projectiles(&self) -> impl Iterator<Item = &Hit> {
        self.hits
            .iter()
            .filter(|h| h.in_lifetime() && h.projectile())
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
