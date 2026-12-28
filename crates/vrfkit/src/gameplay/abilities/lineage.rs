//! Ordered ability source observations. The first live instigator chain,
//! separate Owner path, later possession and world memberships retain
//! their own witnesses. None of these implies a cast or damage credit.
//!
//! Select with [`crate::gameplay::review::Selection::lineage`].

mod graph;
#[cfg(test)]
mod tests;
mod world;

use super::{Possession, sources};
use crate::gameplay::{RosterError, classes, counters::Position, health::EvidenceKind};
use std::sync::Arc;

use crate::gameplay::{
    RecordProvenance,
    actors::Actors,
    health::{Body, Prior},
};
pub(in crate::gameplay) use graph::Builder;

pub(in crate::gameplay) fn original(path: &str) -> Option<&'static str> {
    match path {
        "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C" => {
            Some("/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C")
        }
        "/Game/Characters/Guide/S0/Ability_Q/Pawn_Guide_Q_PossessableScout.Pawn_Guide_Q_PossessableScout_C" => {
            Some("/Game/Characters/Guide/Guide_PC.Guide_PC_C")
        }
        "/Game/Characters/Gumshoe/S0/Ability_Q/Pawn_Gumshoe_Q_PossessableCamera.Pawn_Gumshoe_Q_PossessableCamera_C"
        | "/Game/Characters/Gumshoe/S0/Ability_E/Pawn_Gumshoe_E_PossessableCamera.Pawn_Gumshoe_E_PossessableCamera_C" => {
            Some("/Game/Characters/Gumshoe/Gumshoe_PC.Gumshoe_PC_C")
        }
        "/Game/Characters/Cashew/S0/Ability_4/Pawn_Cashew_4_Spider_LockOn.Pawn_Cashew_4_Spider_LockOn_C" => {
            Some("/Game/Characters/Cashew/Cashew_PC.Cashew_PC_C")
        }
        "/Game/Characters/AggroBot/S0/Ability_X/Pawn_Aggrobot_RollyPolly.Pawn_Aggrobot_RollyPolly_C" => {
            Some("/Game/Characters/AggroBot/AggroBot_PC.AggroBot_PC_C")
        }
        _ => sources::original(path),
    }
}

/// A source observed at a physical cut. An unresolved reference never uses a
/// later ownership write to explain an earlier action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Source {
    Null,
    Body(Body),
    Controlled { body: Body, proof: Possession },
    Unresolved { pawn_net_guid: u32 },
}

impl Source {
    #[must_use]
    pub fn body(&self) -> Option<Body> {
        match self {
            Self::Body(body) | Self::Controlled { body, .. } => Some(*body),
            _ => None,
        }
    }

    #[must_use]
    pub fn player(&self) -> Option<u32> {
        self.body().map(|body| body.player_state_net_guid)
    }

    pub(in crate::gameplay) fn resolve(
        actors: &Actors,
        prior: &Prior<'_>,
        pawn: u32,
        at: RecordProvenance,
    ) -> Self {
        if pawn == 0 {
            return Self::Null;
        }
        if let Some(class) = actors.get(pawn).and_then(|actor| original(&actor.class)) {
            if let Some((body, proof)) = sources::controlled(actors, prior, pawn, at, class) {
                return Self::Controlled { body, proof };
            }
        } else if let Some(body) = prior.body(pawn, at) {
            return Self::Body(body);
        }
        Self::Unresolved {
            pawn_net_guid: pawn,
        }
    }
}

/// One stream-local generation. A compatible channel wake keeps the
/// original opening. Actor ordinals and field ordinals are separate.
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
        let a = actors.get(actor)?;
        Some(Self {
            actor,
            opening: a.opened.ordinal,
            path: Arc::clone(&a.class),
            start_ms: a.opened.time,
            packet_id: a.opened.packet,
            channel,
            closing: a.closed.map(|s| s.ordinal),
            end_ms: a.closed.map(|s| s.time),
            end_packet: a.closed.map(|s| s.packet),
        })
    }

    /// A field on the closing packet may precede the close.
    #[must_use]
    pub fn includes(&self, at: Position) -> bool {
        let s = at.source;
        self.start_ms <= s.time_ms
            && self.packet_id <= s.packet_id
            && self.end_ms.is_none_or(|t| s.time_ms <= t)
            && self.end_packet.is_none_or(|p| s.packet_id <= p)
    }

    #[must_use]
    pub fn class(&self) -> Option<&'static classes::Class> {
        classes::lookup(&self.path).filter(|c| c.ability.is_some())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub at: Position,
    pub role: EvidenceKind,
    /// None invalidates a previous value. Zero is a transmitted clear.
    /// Static Owner references cannot identify a player.
    pub value: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub owner: Write,
    pub instigator: Write,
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
    /// One or two ordered Instigator steps.
    pub primary: Branch,
    /// A direct Owner may resolve to a different body and player.
    pub owner: Option<Branch>,
    /// Independently checked Owner-prefixed paths to the same body.
    pub corroboration: Vec<Branch>,
    /// The first live control proof for this path, possibly later.
    pub possession: Option<Control>,
    /// A replacement, clear or invalidation, never a presumed expiry.
    pub changed_at: Option<Position>,
}

impl Observation {
    #[must_use]
    pub fn split(&self) -> bool {
        self.owner.as_ref().is_some_and(|o| {
            o.body.player_state_net_guid != self.primary.body.player_state_net_guid
        })
    }
    #[must_use]
    pub fn deferred(&self) -> bool {
        self.primary
            .steps
            .first()
            .is_some_and(|w| w.at.field_row_ordinal < self.at.field_row_ordinal)
    }
    #[must_use]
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
    /// A manager's allocation, or an arena's assigned class. An allocation
    /// can be transmitted before some or all of the proxy actors open.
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
    /// Only explicit zeroes were transmitted, with no usable positive path.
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub lifetime: Lifetime,
    pub references: Vec<Write>,
    /// Whole-history comparator only, never used to create a prior binding.
    pub ordinary_body: Option<u32>,
    pub observations: Vec<Observation>,
    pub pairs: Vec<Pair>,
    pub infrastructure: Option<Infrastructure>,
    pub refusal: Option<Refusal>,
}

fn changes(writes: &[Write], role: EvidenceKind) -> bool {
    let mut values = writes
        .iter()
        .filter(|w| w.role == role)
        .filter_map(|w| w.value)
        .filter(|&v| v != 0);
    values.next().is_some_and(|v| values.any(|next| next != v))
}

impl Record {
    /// Return a scalar only for one proven player and no split role.
    #[must_use]
    pub fn player(&self) -> Option<u32> {
        let player = self.observations.first()?.player()?;
        (self.refusal.is_none() && self.observations.iter().all(|o| o.player() == Some(player)))
            .then_some(player)
    }

    /// First live possession of the original path across Owner changes.
    #[must_use]
    pub fn first_control(&self) -> Option<&Control> {
        let mut iter = self.observations.iter();
        let mut prev = iter.next()?;
        if prev.possession.is_some() {
            return prev.possession.as_ref();
        }
        for obs in iter {
            if prev.primary != obs.primary || prev.changed_at != Some(obs.at) {
                break;
            }
            if obs.possession.is_some() {
                return obs.possession.as_ref();
            }
            prev = obs;
        }
        None
    }

    /// Require an already complete chain at the original child Instigator.
    /// Later evidence following a deferred chain remains in first_control.
    #[must_use]
    pub fn delayed_confirmation(&self) -> Option<&Control> {
        let first = self.observations.first()?;
        self.first_control()
            .filter(|p| !first.deferred() && p.at.field_row_ordinal > first.at.field_row_ordinal)
    }

    /// The Python lifecycle's stable-role, first-cut instigator policy.
    #[must_use]
    pub fn existing(&self) -> bool {
        let Some(first) = self.observations.first() else {
            return false;
        };
        !first.split()
            && !first.deferred()
            && self.refusal.is_none()
            && ![EvidenceKind::Owner, EvidenceKind::Instigator]
                .into_iter()
                .any(|r| changes(&self.references, r))
            && self
                .ordinary_body
                .is_none_or(|id| id == first.primary.body.character_net_guid)
            && (first.primary.steps.len() == 1
                || first.possession.as_ref().is_some_and(|p| p.at == first.at))
    }

    #[must_use]
    pub fn role(&self) -> Role {
        if self.infrastructure.is_some() {
            return Role::Infrastructure;
        }
        let Some(first) = self.observations.first().filter(|_| self.refusal.is_none()) else {
            return Role::Unresolved;
        };
        if self.observations.iter().any(Observation::split) {
            Role::Split
        } else if changes(&self.references, EvidenceKind::Instigator) {
            Role::Replacement
        } else if first.primary.steps.len() == 1 {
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
    /// Field ordinals. An invalidation blocks traversal at that cut.
    pub refused: Vec<u64>,
    pub roster_error: Option<RosterError>,
}

impl History {
    #[must_use]
    pub fn for_actor(&self, actor: u32) -> Option<&Record> {
        self.records.iter().find(|r| r.lifetime.actor == actor)
    }

    /// Primary-role observations. A split remains visible on the result.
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
