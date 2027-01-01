#![forbid(unsafe_code)]

//! Ordered KDA and combat-score evidence. Prior opposition requires both
//! teams at the hit. Retrospective opposition is separately available after
//! the stream has supplied late team declarations.
mod capture;
mod ledger;
pub mod snapshots;
mod source;

pub use crate::counters::{Origin, Position, Write};
use crate::{
    Team,
    counters::{Reference, Stream},
    projection,
};
use std::{collections::BTreeMap, ops::Range};
use vrf_decode::{
    Route, Routes,
    wire::{Counts, health::Damage},
};
use vrf_engine::{ReplayEvent, ReplaySummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Side {
    pub position: Position,
    pub team: Team,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Participation {
    pub position: Position,
    pub player_state_net_guid: u32,
    pub reason: Reason,
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    Spawned { character: u32 },
    Respawn { character: u32, link: Position },
    Away { penalized: bool },
    Lethal { hit: usize },
}
impl Reason {
    pub const fn active(self) -> bool {
        matches!(
            self,
            Self::Spawned { .. } | Self::Respawn { .. } | Self::Away { penalized: false }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Suppression {
    FallDamage,
    GrenadierAuxiliarySection,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub fields: Range<u64>,
    pub position: Position,
    pub assists_position: Option<Position>,
    pub player_state_link: Position,
    pub victim_spawn: Option<Position>,
    pub prior_opposition: Option<bool>,
    pub victim_player_state: u32,
    pub damage: Box<Damage>,
    pub suppression: Option<Suppression>,
    pub bomb_explosion: bool,
}

impl Hit {
    pub fn call_bounds(&self) -> Option<(Position, Position)> {
        if !self.fields.contains(&self.position.field_row_ordinal) {
            return None;
        }
        let at = |field_row_ordinal| Position {
            field_row_ordinal,
            ..self.position
        };
        Some((at(self.fields.start), at(self.fields.end - 1)))
    }

    pub fn unsuppressed_damage_points(&self) -> Option<u32> {
        let value = self.damage.damage_taken;
        (0.0..4_294_967_296.0)
            .contains(&value)
            .then(|| value.floor() as u32)
    }

    pub fn unresolved_section(&self) -> Option<u32> {
        if self.suppression != Some(Suppression::GrenadierAuxiliarySection) {
            return None;
        }
        let id = self
            .damage
            .life_changes
            .as_ref()?
            .last()?
            .component_net_guid;
        (id != 0).then_some(id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Counter {
    Score,
    Kills,
    Deaths,
    Assists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Term {
    pub hit: usize,
    pub field_row_ordinal: u64,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    Damage { points: u32 },
    Kill { alive: u8 },
    Multi { opposing: bool },
    Death,
    Assist { index: u8, code: u8 },
}

impl Kind {
    pub const fn points(self) -> u32 {
        match self {
            Self::Damage { points } => points,
            Self::Kill { alive } => 50 + 20 * alive as u32,
            Self::Multi { .. } => 50,
            Self::Assist { code: 2..=15, .. } => 25,
            _ => 0,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Points {
    pub damage: u64,
    pub kills: u64,
    pub opposing_multi: u64,
    pub other_multi: u64,
    pub assists: u64,
}

impl Points {
    pub fn total(self) -> u64 {
        self.damage + self.kills + self.opposing_multi + self.other_multi + self.assists
    }
    pub fn include(&mut self, interval: &Interval) {
        if interval.counter != Counter::Score {
            return;
        }
        for term in &interval.terms {
            let amount = u64::from(term.kind.points());
            match term.kind {
                Kind::Damage { .. } => self.damage += amount,
                Kind::Kill { .. } => self.kills += amount,
                Kind::Multi { opposing: true } => self.opposing_multi += amount,
                Kind::Multi { opposing: false } => self.other_multi += amount,
                Kind::Assist { .. } => self.assists += amount,
                Kind::Death => {}
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interval {
    pub counter: Counter,
    pub write: Write,
    pub previous: Option<Write>,
    pub observed_delta: Option<i64>,
    pub suppressed_damage: u64,
    pub unresolved_sections: u64,
    pub terms: Vec<Term>,
}
impl Interval {
    pub fn player_state_net_guid(&self) -> u32 {
        self.write.position.source.actor_net_guid
    }
    pub fn expected_delta(&self) -> u64 {
        if self.counter == Counter::Score {
            self.terms.iter().map(|t| u64::from(t.kind.points())).sum()
        } else {
            self.terms.len() as u64
        }
    }
    pub fn unsuppressed_delta(&self) -> u64 {
        self.expected_delta() + self.suppressed_damage
    }
    pub fn matches(&self) -> Option<bool> {
        if self.unresolved_sections == 0 {
            self.measured_matches()
        } else {
            None
        }
    }
    pub fn measured_matches(&self) -> Option<bool> {
        Some(u64::try_from(self.observed_delta?) == Ok(self.expected_delta()))
    }
    pub fn points(&self) -> Option<Points> {
        if self.counter != Counter::Score {
            return None;
        }
        let mut totals = Points::default();
        totals.include(self);
        Some(totals)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub player_state_net_guid: u32,
    pub counter: Counter,
    pub terms: Vec<Term>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Coverage {
    pub wire: Counts,
    pub without_player: u64,
    pub without_reciprocal: u64,
    pub without_prior_teams: u64,
    pub null_type_lethals: u64,
    pub same_side_assists: u64,
    pub compared: u64,
    pub mismatched: u64,
    pub no_baseline: u64,
    pub inconclusive: u64,
}

#[derive(Debug, Default, PartialEq)]
pub struct History {
    pub origin: Origin,
    pub coverage: Coverage,
    pub sides: BTreeMap<u32, Side>,
    pub participation: Vec<Participation>,
    pub hits: Vec<Hit>,
    pub intervals: Vec<Interval>,
    pub pending: Vec<Pending>,
}

impl History {
    pub fn retrospective_opposition(&self, hit: usize) -> Option<bool> {
        let row = self.hits.get(hit)?;
        Some(
            self.sides.get(&row.victim_player_state)?.team
                != self.sides.get(&row.damage.damager_player_state)?.team,
        )
    }
    pub fn attributed_hits(&self) -> impl Iterator<Item = (&Hit, bool)> {
        self.hits
            .iter()
            .filter_map(|h| Some((h, h.prior_opposition?)))
    }
    pub fn kda(&self) -> impl Iterator<Item = &Interval> {
        self.intervals
            .iter()
            .filter(|i| i.counter != Counter::Score)
    }
    pub fn scores(&self) -> impl Iterator<Item = &Interval> {
        self.intervals
            .iter()
            .filter(|i| i.counter == Counter::Score)
    }
    pub fn pending_kda(&self) -> impl Iterator<Item = &Pending> {
        self.pending.iter().filter(|p| p.counter != Counter::Score)
    }
    pub fn for_counter(
        &self,
        state: u32,
        counter: Counter,
    ) -> impl DoubleEndedIterator<Item = &Interval> {
        self.intervals
            .iter()
            .filter(move |i| i.counter == counter && i.player_state_net_guid() == state)
    }
    pub fn last(&self, state: u32, counter: Counter) -> Option<Write> {
        self.for_counter(state, counter)
            .next_back()
            .map(|i| i.write)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured score layout")]
    Unsupported,
    #[error("both damage routes are required")]
    MissingWire,
    #[error("inconsistent score evidence or counters")]
    Incomplete,
    #[error("invalid {field} declaration or value at row {row}")]
    Field { row: u64, field: &'static str },
    #[error("conflicting actor or component at row {row}")]
    Binding { row: u64 },
    #[error("invalid damage or assist at row {row}")]
    Damage { row: u64 },
    #[error("unknown victim or inconsistent live count at row {row}")]
    Roster { row: u64 },
}

enum Action {
    Participation(Position, u32, Reason),
    Hit(usize),
    Write(Counter, Write),
}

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

counter_history!(Routes::only(Builder::WIRE_ROUTES));

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::DamageBase, Route::DamagePoint];
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) =
                projection::enter(&mut self.stream.branch, event, Error::Incomplete)?
            {
                self.layout = source::Layout::new(branch).ok_or(Error::Unsupported)?;
                self.history.coverage.wire.routes = Routes::only(Self::WIRE_ROUTES);
            }
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows)?;
            }
            Ok(())
        })
    }

    pub fn finish(mut self, replay: &ReplaySummary, origin: Origin) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let counts = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        let actors = &self.stream.actors;
        if !self.stream.complete(replay, origin)
            || Self::WIRE_ROUTES.iter().any(|&r| {
                !counts.routes.contains(r) || counts.get(r) != self.history.coverage.wire.get(r)
            })
            || self
                .history
                .sides
                .values()
                .any(|s| !actors.consistent(s.position.source))
            || self
                .history
                .hits
                .iter()
                .any(|h| !actors.consistent(h.position.source))
        {
            return Err(Error::Incomplete);
        }
        self.history.origin = origin;
        self.history.compare(self.actions)?;
        Ok(self.history)
    }
}
