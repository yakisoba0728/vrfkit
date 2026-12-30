#![forbid(unsafe_code)]

//! Replicated phase properties, paired transitions and effect commands.
//! Property snapshots are available independently in the checkpoint reader.
mod capture;
mod commands;
mod intervals;
mod loops;
pub mod programs;
mod recipients;
mod targets;
use crate::{blinds, context::Context, counters::Position, effects};
pub(crate) use capture::Collector as PropertyCollector;
pub use intervals::{Censor, Role, Span, Transition};
pub use loops::{Loop, LoopKind, Stop};
pub use recipients::{BlindLink, Command};
pub use targets::{Levitation, Reference, Target, Trail, TrailWindow};
use vrf_decode::Route;
use vrf_engine::{ReplayEvent, ReplaySummary};

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Properties {
    pub readings: Vec<Reading>,
    pub references: Vec<Reference>,
    pub trail_windows: Vec<TrailWindow>,
    pub levitations: Vec<Levitation>,
    pub refused: Vec<Refusal>,
}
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
    pub programs: programs::History,
    pub readings: Vec<Reading>,
    pub references: Vec<Reference>,
    pub trail_windows: Vec<TrailWindow>,
    pub levitations: Vec<Levitation>,
    pub transitions: Vec<Transition>,
    pub spans: Vec<Span>,
    pub loops: Vec<Loop>,
    pub refused: Vec<Refusal>,
    pub blinds: Result<blinds::History, blinds::Error>,
    pub blind_links: Vec<BlindLink>,
    pub effects: Result<effects::History, effects::Error>,
}
impl History {
    pub fn for_actor(&self, actor: u32) -> impl Iterator<Item = &Reading> {
        self.readings
            .iter()
            .filter(move |v| v.at.source.actor_net_guid == actor)
    }
    pub fn reading_at(
        &self,
        actor: u32,
        component: Option<u32>,
        field: Field,
        row: u64,
    ) -> Option<&Reading> {
        let same = |point: Position| {
            point.source.actor_net_guid == actor
                && point.source.object_net_guid == component
                && point.field_row_ordinal <= row
        };
        let value = self
            .readings
            .iter()
            .rev()
            .find(|v| v.field == field && same(v.at))?;
        let broken = self
            .refused
            .iter()
            .rev()
            .take_while(|r| r.first.field_row_ordinal >= value.at.field_row_ordinal)
            .any(|r| r.field == field && r.issue != Issue::ScreenPair && same(r.first));
        (!broken).then_some(value)
    }
    pub fn fuel_at(&self, actor: u32, component: u32, row: u64) -> Fuel {
        let latest = |field| self.reading_at(actor, Some(component), field, row);
        let amount = latest(Field::CurrentFuel).and_then(|v| match v.value {
            Value::Scalar(n) => Some((v.at, n)),
            _ => None,
        });
        let draining = latest(Field::IsFuelDraining).and_then(|v| match v.value {
            Value::Flag(n) => Some((v.at, n)),
            _ => None,
        });
        Fuel { amount, draining }
    }
}

pub(crate) struct Builder {
    properties: PropertyCollector,
    blinds: blinds::Builder,
    effects: effects::Builder,
    commands: commands::Collector,
}
impl Default for Builder {
    fn default() -> Self {
        Self {
            properties: PropertyCollector::default(),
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
    pub fn observe(&mut self, event: &ReplayEvent<'_>, base: Option<u64>, ctx: &Context) {
        let _ = self.blinds.observe(event);
        let _ = self.effects.observe(event);
        let (ReplayEvent::Records(rows), Some(start), Some(branch)) =
            (event, base, ctx.stream.branch.as_deref())
        else {
            return;
        };
        self.commands.observe(ctx.actors(), *rows, start, branch);
        if let Some(version) = vrf_decode::measured_version(branch) {
            self.properties.observe(ctx.actors(), *rows, start, version);
        }
    }
    pub fn finish(self, replay: &ReplaySummary, ctx: &Context) -> History {
        let actors = ctx.actors();
        let blinds = self.blinds.finish(replay);
        let blind_links = blinds
            .as_ref()
            .map(|h| self.commands.blind_links(h, actors))
            .unwrap_or_default();
        let loops = self.commands.loops(actors);
        let properties = self.properties.checked(actors);
        let mut history = History {
            programs: properties.programs.finish(actors, &properties.channels),
            loops,
            blind_links,
            blinds,
            effects: self.effects.finish(replay),
            readings: properties.values.readings,
            references: properties.values.references,
            trail_windows: properties.values.trail_windows,
            levitations: properties.values.levitations,
            refused: properties.values.refused,
            transitions: Vec::new(),
            spans: Vec::new(),
        };
        history.fold(actors, &properties.channels);
        history
    }
}
