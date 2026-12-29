//! Observed recipient changes and independent activation evidence.
//!
//! Select with [`crate::gameplay::review::Selection::phases`]. An effect
//! clock, a command and an actual replicated change are separate observations.
//! No actor close supplies a missing deactivation time.

mod capture;
pub(in crate::gameplay) use capture::Collector as PropertyCollector;
mod commands;
mod intervals;
mod loops;
pub mod programs;
mod recipients;
mod targets;
#[cfg(test)]
mod tests;
pub use intervals::{Censor, Role, Span, Transition};
pub use loops::{Loop, LoopKind, Stop};
pub use recipients::{BlindLink, Command};
pub use targets::{Levitation, Reference, Target, Trail, TrailWindow};

use crate::{
    ReplayEvent, ReplaySummary,
    gameplay::{blinds, counters::Position, effects, review::Context},
    wire::Route,
};

/// Property snapshots have no command-derived windows or transitions.
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Properties {
    pub readings: Vec<Reading>,
    pub references: Vec<Reference>,
    pub trail_windows: Vec<TrailWindow>,
    pub levitations: Vec<Levitation>,
    pub refused: Vec<Refusal>,
}

/// Measured phase declarations. Identically numbered fields on different
/// classes are not interchangeable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Field {
    WallActivated,
    IsActivated,
    IsBurrowed,
    IsArmed,
    Deployed,
    CurrentFuel,
    IsFuelDraining,
    ConcussLevel,
    SmokeState,
    BeginBuildingWall,
    BeginFadeOut,
    MulticastBeginDissipate,
    DestroySmoke,
    ProjectileStopped,
    ProjectileThrown,
    CurrentState,
    Owner,
    TrailManager,
    Trails,
    SpawnedBlast,
    Projectile,
    ProxyManager,
    PlayerLevitatePositions,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Value {
    Flag(bool),
    Scalar(f64),
    Code(u8),
    Count(u32),
    Owner(u32),
    DelayBeforeFuelDrain,
    DeactivateCooldown,
    Command,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub at: Position,
    pub field: Field,
    pub value: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Issue {
    Declaration,
    Owner,
    Receiver,
    Clock,
    Window,
    Unsupported,
    ScreenPair,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub first: Position,
    pub field: Field,
    pub issue: Issue,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Fuel {
    pub amount: Option<(Position, f64)>,
    pub draining: Option<(Position, bool)>,
}

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct History {
    /// Synchronized timer settings and numeric trap transitions.
    pub programs: programs::History,
    pub readings: Vec<Reading>,
    pub references: Vec<Reference>,
    /// Sparse manager writes, including positive no-edits and clears.
    pub trail_windows: Vec<TrailWindow>,
    pub levitations: Vec<Levitation>,
    pub transitions: Vec<Transition>,
    pub spans: Vec<Span>,
    pub loops: Vec<Loop>,
    pub refused: Vec<Refusal>,
    /// Sparse recipient array histories independent of the effect commands.
    pub blinds: Result<blinds::History, blinds::Error>,
    /// One row per blind lifetime, in the same order. No row on a failed fold.
    pub blind_links: Vec<BlindLink>,
    /// Replication generations and per-change contexts on the target component.
    pub effects: Result<effects::History, effects::Error>,
}

impl History {
    pub fn for_actor(&self, actor: u32) -> impl Iterator<Item = &Reading> {
        self.readings
            .iter()
            .filter(move |r| r.at.source.actor_net_guid == actor)
    }

    /// Latest verified literal on this receiver through a main-stream field row.
    /// A rejected write to that field clears the previous value. Missing
    /// corroboration for a screen phase does not erase its actor's raw flag.
    /// This is a historical reading, independent of receiver lifetime at `row`.
    #[must_use]
    pub fn reading_at(
        &self,
        actor: u32,
        component: Option<u32>,
        field: Field,
        row: u64,
    ) -> Option<&Reading> {
        let target = |at: Position| {
            at.source.actor_net_guid == actor
                && at.source.object_net_guid == component
                && at.field_row_ordinal <= row
        };
        let reading = self
            .readings
            .iter()
            .rev()
            .find(|r| r.field == field && target(r.at))?;
        let invalidated = self
            .refused
            .iter()
            .rev()
            .take_while(|r| r.first.field_row_ordinal >= reading.at.field_row_ordinal)
            .any(|r| r.field == field && r.issue != Issue::ScreenPair && target(r.first));
        (!invalidated).then_some(reading)
    }

    /// Last independent amount and drain flag through a physical field row.
    /// An unreadable amount does not clear the drain flag or vice versa.
    #[must_use]
    pub fn fuel_at(&self, actor: u32, component: u32, row: u64) -> Fuel {
        let latest = |field| self.reading_at(actor, Some(component), field, row);
        Fuel {
            amount: latest(Field::CurrentFuel).and_then(|r| match r.value {
                Value::Scalar(v) => Some((r.at, v)),
                _ => None,
            }),
            draining: latest(Field::IsFuelDraining).and_then(|r| match r.value {
                Value::Flag(v) => Some((r.at, v)),
                _ => None,
            }),
        }
    }
}

pub(in crate::gameplay) struct Builder {
    capture: capture::Collector,
    blinds: blinds::Builder,
    effects: effects::Builder,
    commands: commands::Collector,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            capture: capture::Collector::default(),
            blinds: blinds::Builder::default(),
            effects: effects::Builder::with_changes(),
            commands: commands::Collector::default(),
        }
    }
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[
        Route::ActiveBlinds,
        Route::GameplayEffects,
        Route::EffectStop,
        Route::ActiveEffects,
    ];

    pub fn observe(&mut self, event: &ReplayEvent<'_>, first: Option<u64>, context: &Context) {
        // Each builder remembers its own error. An invalid blind delta must
        // not discard independent gameplay-effect changes or phase flags.
        let _ = self.blinds.observe(event);
        let _ = self.effects.observe(event);
        if let (ReplayEvent::Records(batch), Some(row), Some(branch)) =
            (event, first, context.stream.branch.as_deref())
        {
            self.commands.observe(context.actors(), *batch, row, branch);
            if let Some(version) = vrf_decode::measured_version(branch) {
                self.capture.observe(context.actors(), *batch, row, version);
            }
        }
    }

    pub fn finish(self, replay: &ReplaySummary, context: &Context) -> History {
        let blinds = self.blinds.finish(replay);
        let blind_links = blinds
            .as_ref()
            .map(|b| self.commands.blind_links(b, context.actors()))
            .unwrap_or_default();
        let loops = self.commands.loops(context.actors());
        let mut history = History {
            blinds,
            blind_links,
            loops,
            effects: self.effects.finish(replay),
            programs: programs::History::default(),
            readings: Vec::new(),
            references: Vec::new(),
            trail_windows: Vec::new(),
            levitations: Vec::new(),
            transitions: Vec::new(),
            spans: Vec::new(),
            refused: Vec::new(),
        };
        self.capture.finish(context.actors(), &mut history);
        history
    }
}
