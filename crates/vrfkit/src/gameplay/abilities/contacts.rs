//! Observations on projectile lifetimes. Select with
//! [`crate::gameplay::review::Selection::contacts`].
//!
//! Collision counters, replicated motion, replay-controller requests, stop
//! commands and forecasts have independent meanings and clocks. Exact vector
//! equality is used for Hunter trails and indicators. Only the separate
//! placement comparison quantizes an effect location to spawn precision.

mod bolts;
mod capture;
mod commands;
pub mod damage;
mod forecast;
mod groups;
mod placements;
mod sounds;
#[cfg(test)]
mod tests;
mod values;

use super::lineage::Lifetime;
use crate::gameplay::counters::Position;
pub(in crate::gameplay) use capture::Builder;
pub use forecast::{Expansion, Forecast, PathPoint, Prediction, Segment};

const RECON: &str = "/Game/Characters/Hunter/S0/Ability_Q/Projectile_Hunter_Q_RevealBolt.Projectile_Hunter_Q_RevealBolt_C";
const SHOCK: &str = "/Game/Characters/Hunter/S0/Ability_4/Projectile_Hunter_4_ExplosiveBolt.Projectile_Hunter_4_ExplosiveBolt_C";
const PROTOTYPE: &str = "/Game/Characters/Hunter/S0/Ability_4/AnimationUpdatePrototype/Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance.Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance_C";
const REVEAL: &str = "/Game/Characters/Hunter/S0/Ability_Q/Ability_Hunter_Q_RevealBolt_Signature.Ability_Hunter_Q_RevealBolt_Signature_C";
const EXPLOSIVE: &str = "/Game/Characters/Hunter/S0/Ability_4/Ability_Hunter_4_BoltExplosive.Ability_Hunter_4_BoltExplosive_C";
const HOOK: &str = "/Game/Characters/Cable/S0/Ability_X/Actor_FishingHook.Actor_FishingHook_C";
const WARNING: &str = "/Game/Characters/Cable/S0/Ability_X/GameObject_FishingHook_BouncingTrajectoryWarning.GameObject_FishingHook_BouncingTrajectoryWarning_C";
const SPEED: &str = "/Script/ShooterGame.FiniteSpeedMovementComponent";
const PRECALC: &str = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent";

fn bolt(class: &str) -> bool {
    matches!(class, RECON | SHOCK | PROTOTYPE)
}
fn before_packet(a: Position, b: Position) -> bool {
    a.precedes(b) && a.source.packet_id < b.source.packet_id
}
fn exact(a: [f64; 3], b: [f64; 3]) -> bool {
    a.map(f64::to_bits) == b.map(f64::to_bits)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Field {
    Counter,
    Movement,
    Stop,
    MaximumRange,
    Indicator,
    Trail,
    Selection,
    Cue,
    Prediction,
    Children,
    Forecast,
    Warnings,
    Initialize,
    Owner,
    Instigator,
    Bolt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Issue {
    Actor,
    Component,
    Declaration,
    Order,
    Window,
    Projection,
    Asset,
    Context,
    Unmeasured,
    /// Individual records remain available even without a complete chain.
    Incomplete(BoltIssue),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BoltIssue {
    Rival,
    Owner,
    Stop,
    Destroy,
    PacketOrder,
    Launch,
    Cue,
    Trail,
    Counter,
    Movement,
    Hit,
    MaximumRange,
    Terminal,
    CounterTotal,
    TrailCount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub at: Position,
    pub field: Field,
    pub projectile: Option<u32>,
    pub issue: Issue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Collision {
    pub at: Position,
    pub count: u32,
    pub previous: Option<u32>,
    /// No earlier observation on this actor, including invalidated writes.
    pub initial: bool,
}

impl Collision {
    /// A decrease cannot be used to bridge a reset.
    #[must_use]
    pub fn delta(self) -> Option<u32> {
        self.count.checked_sub(self.previous?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    pub at: Position,
    pub location: [f64; 3],
    pub velocity: [f64; 3],
}

impl Motion {
    #[must_use]
    pub fn moving(&self) -> bool {
        self.velocity != [0.; 3]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trail {
    pub at: Position,
    pub location: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorRole {
    Generic,
    Bounce,
    Destroy,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Indicator {
    pub at: Position,
    pub role: IndicatorRole,
    pub location: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stop {
    pub at: Position,
    pub handle: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CueRole {
    AudioBounce,
    Ricochet,
    Bounce,
    LastBounce,
    Hit,
    LoopStop,
    Stick,
    Land,
    Silence,
}

impl CueRole {
    #[must_use]
    pub fn bounce(self) -> bool {
        matches!(
            self,
            Self::AudioBounce | Self::Ricochet | Self::Bounce | Self::LastBounce
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Live,
    Later,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Cue {
    pub first: Position,
    pub last: Position,
    pub projectile: Lifetime,
    pub status: Status,
    pub role: CueRole,
    /// Verified effect package and separate requested audio event.
    pub package: String,
    pub sound: Option<String>,
    pub intensity: Option<f32>,
    pub location: [f64; 3],
    pub rotation: [f32; 3],
    pub start_movement_time: f32,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct CounterGroup {
    pub actor: u32,
    pub time_ms: u32,
    pub counters: Vec<Collision>,
    pub cues: Vec<Cue>,
    pub movement: Vec<Motion>,
    pub stops: Vec<Stop>,
    /// First strictly later nonzero velocity, before the first stop if one exists.
    pub later_moving: Option<Motion>,
    pub contested: bool,
}

impl CounterGroup {
    fn single(&self) -> Option<Collision> {
        let ([cue], [count]) = (self.cues.as_slice(), self.counters.as_slice()) else {
            return None;
        };
        (!self.contested && before_packet(cue.last, count.at)).then_some(*count)
    }
    /// Direct cue with exactly one measured unit increment in a later packet.
    #[must_use]
    pub fn unit(&self) -> bool {
        self.single().and_then(Collision::delta) == Some(1)
    }
    /// Diagnostic accepting a first observed one under a zero-baseline assumption.
    #[must_use]
    pub fn unit_from_zero(&self) -> bool {
        self.single()
            .is_some_and(|c| c.delta() == Some(1) || (c.initial && c.count == 1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum State {
    Zero,
    One,
    Two,
    Return,
    Idle,
    Clear,
    Null,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub at: Position,
    pub state: State,
}

impl Selection {
    #[must_use]
    pub fn selected(self) -> Option<usize> {
        match self.state {
            State::Zero | State::Return => Some(0),
            State::One => Some(1),
            State::Two => Some(2),
            State::Idle | State::Clear | State::Null => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Ricochet {
    pub cue: Cue,
    pub indicator: Indicator,
    pub trail: Trail,
    pub counter: Collision,
    pub movement: Motion,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Terminal {
    pub hit: Cue,
    pub indicator: Indicator,
    pub destroy: Indicator,
}

/// Physical order, including the same-millisecond pre-stop and post-stop case.
/// An explicit range-limit command can replace the normal terminal pair.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Bolt {
    pub projectile: Lifetime,
    pub owner: Lifetime,
    pub owner_write: Position,
    pub selection: Option<Selection>,
    pub launch: Trail,
    pub ricochets: Vec<Ricochet>,
    pub stop: Stop,
    pub destroy: Indicator,
    pub terminal: Option<Terminal>,
    pub maximum_range: Option<Position>,
}

impl Bolt {
    #[must_use]
    pub fn selected_matches(&self) -> Option<bool> {
        Some(self.selection?.selected()? == self.ricochets.len())
    }
}

/// Individually verified subsequences without a complete bounce count.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PartialBolt {
    pub projectile: Lifetime,
    pub issue: BoltIssue,
    pub stop: Option<Stop>,
    pub ricochets: Vec<Ricochet>,
    pub terminal: Option<Terminal>,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Reported {
    Indicator(Indicator),
    Hit(Box<Cue>),
}

/// Mutual uniqueness on positive instigator, replay millisecond and quantized point.
/// A destination may open before its indicator. Ownership stays independent.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Placement {
    pub projectile: Lifetime,
    pub reported: Reported,
    pub stop: Stop,
    pub destination: Lifetime,
    pub spawn: [f32; 3],
    pub instigator: u32,
    pub source_write: Position,
    pub destination_write: Position,
    pub direct_owner: bool,
    pub shared_owner: bool,
}

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub projectiles: Vec<Lifetime>,
    pub collisions: Vec<Collision>,
    pub movement: Vec<Motion>,
    pub stops: Vec<Stop>,
    pub maximum_range: Vec<Position>,
    pub indicators: Vec<Indicator>,
    pub trails: Vec<Trail>,
    pub paths: Vec<Prediction>,
    pub forecasts: Vec<Forecast>,
    pub cues: Vec<Cue>,
    pub groups: Vec<CounterGroup>,
    pub selections: Vec<Selection>,
    pub bolts: Vec<Bolt>,
    pub partial_bolts: Vec<PartialBolt>,
    pub placements: Vec<Placement>,
    pub refused: Vec<Refusal>,
}

impl History {
    pub fn for_projectile(&self, actor: u32) -> impl Iterator<Item = &CounterGroup> {
        self.groups.iter().filter(move |g| g.actor == actor)
    }
    pub fn cues_for(&self, actor: u32) -> impl Iterator<Item = &Cue> {
        self.cues
            .iter()
            .filter(move |c| c.projectile.actor == actor)
    }
    pub fn live_bounces(&self) -> impl Iterator<Item = &Cue> {
        self.cues
            .iter()
            .filter(|c| c.status == Status::Live && c.role.bounce())
    }
    pub fn continued(&self, assume_initial_zero: bool) -> impl Iterator<Item = &CounterGroup> {
        self.groups.iter().filter(move |g| {
            g.later_moving.is_some()
                && if assume_initial_zero {
                    g.unit_from_zero()
                } else {
                    g.unit()
                }
        })
    }
    #[must_use]
    pub fn bolt(&self, actor: u32) -> Option<&Bolt> {
        self.bolts.iter().find(|b| b.projectile.actor == actor)
    }
    pub fn ricochets(&self) -> impl Iterator<Item = &Ricochet> {
        self.bolts.iter().flat_map(|b| &b.ricochets)
    }
}
