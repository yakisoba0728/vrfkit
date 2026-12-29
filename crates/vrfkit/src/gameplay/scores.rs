//! Point and combat counter histories in main-stream field order.
//!
//! One owner can receive several credits before its next replicated write.
//! Each comparison uses only the terms since that owner's previous write to
//! the same counter. Pending terms after the last write remain unconfirmed.
//! No average combat score, displayed rounding or rank is inferred.
//!
//! ```no_run
//! use vrfkit::gameplay::scores::{self, Origin};
//! let (history, replay) = scores::read_path("match.vrf", Origin::FirstWrite)?;
//! for update in history.scores().filter(|s| s.matches() == Some(false)) {
//!     println!("check row {}", update.write.position.field_row_ordinal);
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod ledger;
pub mod snapshots;
mod source;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::hit as example_hit;

use super::{
    Team,
    counters::{Reference, Stream},
};
use crate::wire::{self, Route, Routes, health::Damage};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplaySummary};
use std::collections::BTreeMap;
use std::ops::Range;

pub use super::counters::{Origin, Position, Write};

/// First consistent BombTeamComponent.241 observation for a PlayerState.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Side {
    pub position: Position,
    pub team: Team,
}

/// An explicit participation write. Round starts do not reset this set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Participation {
    pub position: Position,
    pub player_state_net_guid: u32,
    pub reason: Reason,
    /// False for an idempotent insert or removal.
    pub changed: bool,
}

/// Source of a participation change. A respawn carries its last preceding
/// pawn-to-state link. A lethal points into [`History::hits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    Spawned { character: u32 },
    Respawn { character: u32, link: Position },
    Away { penalized: bool },
    Lethal { hit: usize },
}

impl Reason {
    #[must_use]
    pub const fn active(self) -> bool {
        !matches!(self, Self::Away { penalized: true } | Self::Lethal { .. })
    }
}

/// A measured exception to the per-hit damage term. Kill and assist
/// contributions are evaluated independently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Suppression {
    FallDamage,
    /// A negative final change after HealthDamageSection with a null or
    /// unregistered section. A nonzero reference leaves its identity open.
    GrenadierAuxiliarySection,
}

/// A complete damage call on a pawn with a preceding PlayerState link.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Hit {
    pub fields: Range<u64>,
    /// Character parameter in this call.
    pub position: Position,
    pub assists_position: Option<Position>,
    pub player_state_link: Position,
    /// Earlier SpawnedCharacter write when the victim is claimed by one active state.
    pub victim_spawn: Option<Position>,
    /// Whether the damager opposed the victim, using only prior reciprocal
    /// victim and team evidence. Unknown sides are distinct from friendly fire.
    pub prior_opposition: Option<bool>,
    pub victim_player_state: u32,
    pub damage: Box<Damage>,
    pub suppression: Option<Suppression>,
    /// Exact class and package check for the death-counter exclusion.
    pub bomb_explosion: bool,
}

impl Hit {
    /// Inclusive first and last field of the entire damage RPC. The
    /// `position` field identifies its Character argument separately.
    #[must_use]
    pub fn call_bounds(&self) -> Option<(Position, Position)> {
        self.fields
            .contains(&self.position.field_row_ordinal)
            .then(|| {
                let at = |field_row_ordinal| Position {
                    field_row_ordinal,
                    ..self.position
                };
                (at(self.fields.start), at(self.fields.end - 1))
            })
    }

    /// Damage term before measured exceptions, independently of team eligibility.
    #[must_use]
    pub fn unsuppressed_damage_points(&self) -> Option<u32> {
        let damage = self.damage.damage_taken;
        (0.0..4_294_967_296.0)
            .contains(&damage)
            .then(|| damage.floor() as u32)
    }

    /// Unregistered, nonzero final section at the time of the call.
    #[must_use]
    pub fn unresolved_section(&self) -> Option<u32> {
        let id = self
            .damage
            .life_changes
            .as_ref()?
            .last()?
            .component_net_guid;
        (self.suppression == Some(Suppression::GrenadierAuxiliarySection) && id != 0).then_some(id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Counter {
    Score,
    Kills,
    Deaths,
    Assists,
}

/// A single contribution. Its unit is points for Score, one credit for
/// the other counters. A zero-point hit or assist is retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Term {
    /// Index in [`History::hits`].
    pub hit: usize,
    /// Character or AssistsList parameter, always before the write.
    pub field_row_ordinal: u64,
    pub kind: Kind,
}

/// Evidence behind a contribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    Damage {
        points: u32,
    },
    /// Victim's active side immediately before removal, including the victim.
    Kill {
        alive: u8,
    },
    Multi {
        opposing: bool,
    },
    Death,
    Assist {
        index: u8,
        code: u8,
    },
}

impl Kind {
    /// Weight in a score interval. A death belongs only to a death counter.
    #[must_use]
    pub const fn points(self) -> u32 {
        match self {
            Self::Damage { points } => points,
            Self::Kill { alive } => 50 + 20 * alive as u32,
            Self::Multi { .. } => 50,
            Self::Assist { code: 2..=15, .. } => 25,
            Self::Assist { .. } | Self::Death => 0,
        }
    }
}

/// Point components for one interval or the union of several intervals.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Points {
    pub damage: u64,
    pub kills: u64,
    pub opposing_multi: u64,
    pub other_multi: u64,
    pub assists: u64,
}

impl Points {
    #[must_use]
    pub fn total(self) -> u64 {
        self.damage + self.kills + self.opposing_multi + self.other_multi + self.assists
    }

    /// Add only Score terms to avoid counting a credit twice.
    pub fn include(&mut self, interval: &Interval) {
        if interval.counter != Counter::Score {
            return;
        }
        for term in &interval.terms {
            let column = match term.kind {
                Kind::Damage { .. } => &mut self.damage,
                Kind::Kill { .. } => &mut self.kills,
                Kind::Multi { opposing: true } => &mut self.opposing_multi,
                Kind::Multi { opposing: false } => &mut self.other_multi,
                Kind::Assist { .. } => &mut self.assists,
                Kind::Death => continue,
            };
            *column += u64::from(term.kind.points());
        }
    }
}

/// One observed counter write. No disagreement modifies the wire value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Interval {
    pub counter: Counter,
    pub write: Write,
    pub previous: Option<Write>,
    /// None at the first write under [`Origin::FirstWrite`].
    pub observed_delta: Option<i64>,
    /// Damage points omitted by the measured exceptions.
    pub suppressed_damage: u64,
    /// Number of suppressed damage terms with an unresolved nonzero section.
    pub unresolved_sections: u64,
    pub terms: Vec<Term>,
}

impl Interval {
    #[must_use]
    pub fn player_state_net_guid(&self) -> u32 {
        self.write.position.source.actor_net_guid
    }

    #[must_use]
    pub fn expected_delta(&self) -> u64 {
        match self.counter {
            Counter::Score => self
                .terms
                .iter()
                .map(|term| u64::from(term.kind.points()))
                .sum(),
            _ => self.terms.len() as u64,
        }
    }

    /// Expected delta if no damage points had been suppressed.
    #[must_use]
    pub fn unsuppressed_delta(&self) -> u64 {
        self.expected_delta() + self.suppressed_damage
    }

    /// No verdict without a baseline or with unresolved section evidence.
    #[must_use]
    pub fn matches(&self) -> Option<bool> {
        self.measured_matches()
            .filter(|_| self.unresolved_sections == 0)
    }

    /// Compare the observed delta to the measured model, including tentative
    /// suppression. Agreement cannot establish a section's identity.
    #[must_use]
    pub fn measured_matches(&self) -> Option<bool> {
        self.observed_delta
            .map(|delta| u64::try_from(delta) == Ok(self.expected_delta()))
    }

    /// Score breakdown, absent on combat counter writes.
    #[must_use]
    pub fn points(&self) -> Option<Points> {
        let mut points = Points::default();
        points.include(self);
        (self.counter == Counter::Score).then_some(points)
    }
}

/// Contributions after the last observed value, or for an unwritten counter.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pending {
    pub player_state_net_guid: u32,
    pub counter: Counter,
    pub terms: Vec<Term>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub wire: wire::Counts,
    /// Damage calls without a player pawn mapping, including world targets.
    pub without_player: u64,
    /// Linked hits missing the reciprocal victim write.
    pub without_reciprocal: u64,
    /// Reciprocal hits missing either earlier team code.
    pub without_prior_teams: u64,
    pub null_type_lethals: u64,
    pub same_side_assists: u64,
    pub compared: u64,
    pub mismatched: u64,
    pub no_baseline: u64,
    /// Intervals with a baseline but unresolved section evidence.
    pub inconclusive: u64,
}

/// Main-stream evidence in physical order. Sides are pre-bound from the
/// full set of agreeing team declarations, never from the winner.
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub origin: Origin,
    pub coverage: Coverage,
    pub sides: BTreeMap<u32, Side>,
    pub participation: Vec<Participation>,
    pub hits: Vec<Hit>,
    pub intervals: Vec<Interval>,
    /// Nonempty queues ordered by PlayerState then counter.
    pub pending: Vec<Pending>,
}

impl History {
    /// Compare the whole-read team declarations used by the score model.
    /// For attribution at the call, see [`Hit::prior_opposition`].
    #[must_use]
    pub fn retrospective_opposition(&self, hit: usize) -> Option<bool> {
        let hit = self.hits.get(hit)?;
        let victim = self.sides.get(&hit.victim_player_state)?;
        let damager = self.sides.get(&hit.damage.damager_player_state)?;
        Some(victim.team != damager.team)
    }

    /// Hits with an earlier reciprocal victim and two earlier team codes.
    pub fn attributed_hits(&self) -> impl Iterator<Item = (&Hit, bool)> {
        self.hits
            .iter()
            .filter_map(|h| Some((h, h.prior_opposition?)))
    }

    /// All observed kill, death and assist counter intervals, including first
    /// writes with no baseline. Does not include pending contributions.
    pub fn kda(&self) -> impl Iterator<Item = &Interval> {
        self.intervals
            .iter()
            .filter(|i| i.counter != Counter::Score)
    }

    /// Physical writes for a particular player and counter without sorting by time.
    pub fn for_counter(&self, state: u32, counter: Counter) -> impl Iterator<Item = &Interval> {
        self.intervals
            .iter()
            .filter(move |i| i.counter == counter && i.player_state_net_guid() == state)
    }

    /// Credits still pending a counter write remain separate from mismatches.
    pub fn pending_kda(&self) -> impl Iterator<Item = &Pending> {
        self.pending.iter().filter(|p| p.counter != Counter::Score)
    }

    pub fn scores(&self) -> impl Iterator<Item = &Interval> {
        self.intervals
            .iter()
            .filter(|i| i.counter == Counter::Score)
    }

    /// Last actual write in field order. An unwritten counter has no value.
    #[must_use]
    pub fn last(&self, state: u32, counter: Counter) -> Option<Write> {
        self.intervals
            .iter()
            .rev()
            .find(|i| i.player_state_net_guid() == state && i.counter == counter)
            .map(|i| i.write)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("score layout not measured on this branch")]
    Unsupported,
    #[error("both damage wire routes are required for score comparisons")]
    MissingWire,
    #[error("missing or inconsistent main-stream evidence")]
    Incomplete,
    #[error("invalid {field} declaration or value at row {row}")]
    Field { row: u64, field: &'static str },
    #[error("invalid actor, component or conflicting binding at row {row}")]
    Binding { row: u64 },
    #[error("incomplete damage or unsupported assist at row {row}")]
    Damage { row: u64 },
    #[error("missing victim or inconsistent live count at row {row}")]
    Roster { row: u64 },
}

enum Action {
    Participation(Position, u32, Reason),
    Hit(usize),
    Write(Counter, Write),
}

/// Observe every reader callback once in file order. A refused input
/// invalidates the builder. Numeric disagreements are returned as intervals.
#[derive(Default)]
pub struct Builder {
    stream: Stream,
    layout: source::Layout,
    links: BTreeMap<u32, Reference>,
    spawns: BTreeMap<u32, Reference>,
    components: BTreeMap<u32, u32>,
    actions: Vec<Action>,
    history: History,
    error: Option<Error>,
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::DamageBase, Route::DamagePoint];

    /// Record metadata and main-stream evidence. Checkpoints are independent.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        main_observation!(self, event, self.stream.branch, |branch| {
            self.layout = source::Layout::new(branch).ok_or(Error::Unsupported)?;
            self.history.coverage.wire.routes = Routes::only(Self::WIRE_ROUTES);
        })
    }

    /// Compare against the counters in this read's own main stream. The
    /// caller selects the baseline explicitly, independently of file length.
    pub fn finish(mut self, replay: &ReplaySummary, origin: Origin) -> Result<History, Error> {
        super::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        let counts = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        if !self.stream.complete(replay, origin)
            || Self::WIRE_ROUTES.iter().any(|&r| {
                !counts.routes.contains(r) || counts.get(r) != self.history.coverage.wire.get(r)
            })
            || self
                .history
                .sides
                .values()
                .any(|s| !self.stream.actors.consistent(s.position.source))
            || self
                .history
                .hits
                .iter()
                .any(|h| !self.stream.actors.consistent(h.position.source))
        {
            return Err(Error::Incomplete);
        }
        self.history.origin = origin;
        self.history.compare(self.actions)?;
        Ok(self.history)
    }
}

/// Read all score and combat counter intervals without retaining movement rows.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
    origin: Origin,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let options = ReadOptions::default().with_wire_routes(Builder::WIRE_ROUTES);
    super::read_history(path, options, Builder::observe, |b, r| b.finish(r, origin))
}
