#![forbid(unsafe_code)]

//! Opt-in main-stream force and projectile observations.
//!
//! [History::events] interleaves complete force calls with property writes
//! in physical order. Predictions, applications and collision counters are
//! separate evidence. No event asserts a knockback, an impact location or a
//! causal link to another packet. Server movement, teleport and network
//! timestamps are independent of the replay and replicated world clocks.
//!
//! Use [read_bytes] or native `read_path`. For a shared traversal include
//! [Builder::requirements] (grouped RPC capture), call [Builder::observe]
//! for every event and [Builder::finish] on success. Checkpoints are ignored.

mod capture;

use crate::support::stream::world::Stream;
pub use crate::{counters::Position, support::stream::world::Error};
use std::collections::BTreeMap;
use vrf_decode::{Route, RouteCounts, Routes};
use vrf_engine::{ReplayEvent, ReplaySummary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Receiver {
    ForceModuleManager,
    HawkFlash,
    FiniteSpeed,
    FloatCurve,
    PrecalculatedProjectile,
    Spline,
}

/// A sparse predicted array edit. The packed type is distinct from the
/// three-bit module type in an [Application]. Null references remain Some(0).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Prediction {
    pub index: u32,
    pub source: Option<u32>,
    pub module_type: Option<u32>,
    pub module_duration: Option<f32>,
    pub character: Option<u32>,
    pub net_timestamp: Option<f32>,
    pub respawn_number: Option<i32>,
    pub context_actor: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Application {
    /// Bit n is set only when parameter handle n was transmitted.
    pub transmitted: u64,
    pub handle_number: u32,
    pub module_type: u8,
    pub source: Option<u32>,
    pub source_location: [f64; 3],
    pub module: u32,
    pub duration: Option<f32>,
    pub character: u32,
    pub net_timestamp: f32,
    pub respawn_number: i32,
    pub context_actor: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IgnoreEdit {
    pub index: u32,
    pub actor_net_guid: u32,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Kind {
    AuthActivePredictedForceModules {
        capacity: u32,
        edits: Vec<Prediction>,
    },
    NetMulticastApplyForceModule(Box<Application>),
    PostControlVelocity([f64; 3]),
    ProjectileGravityScale(f32),
    ServerTeleportTime(f32),
    ServerMovementTime(f32),
    /// Absolute counter write. A repeat or reset is still one observation.
    NumCollisions(u32),
    RequestedIgnoreActors {
        capacity: u32,
        edits: Vec<IgnoreEdit>,
    },
    SpeedAlongSpline(f32),
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Event {
    /// Property parent or first argument of a complete call.
    pub position: Position,
    pub receiver: Receiver,
    pub kind: Kind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Summary {
    pub prediction_writes: usize,
    pub prediction_edits: usize,
    pub prediction_clears: usize,
    pub applications: usize,
    pub applications_by_type: BTreeMap<u8, usize>,
    pub velocity_writes: usize,
    pub gravity_scale_writes: usize,
    pub teleport_time_writes: usize,
    pub movement_time_writes: usize,
    pub collision_counter_writes: usize,
    pub ignore_writes: usize,
    pub ignore_edits: usize,
    pub spline_speed_writes: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub events: Vec<Event>,
    /// Rejected candidate properties or calls, counted once per parent.
    pub refused: Vec<Position>,
}

impl History {
    pub fn summary(&self) -> Summary {
        let mut summary = Summary::default();
        for event in &self.events {
            match &event.kind {
                Kind::AuthActivePredictedForceModules { capacity, edits } => {
                    summary.prediction_writes += 1;
                    summary.prediction_edits += edits.len();
                    summary.prediction_clears += usize::from(*capacity == 0);
                }
                Kind::NetMulticastApplyForceModule(call) => {
                    summary.applications += 1;
                    *summary
                        .applications_by_type
                        .entry(call.module_type)
                        .or_default() += 1;
                }
                Kind::PostControlVelocity(_) => summary.velocity_writes += 1,
                Kind::ProjectileGravityScale(_) => summary.gravity_scale_writes += 1,
                Kind::ServerTeleportTime(_) => summary.teleport_time_writes += 1,
                Kind::ServerMovementTime(_) => summary.movement_time_writes += 1,
                Kind::NumCollisions(_) => summary.collision_counter_writes += 1,
                Kind::RequestedIgnoreActors { edits, .. } => {
                    summary.ignore_writes += 1;
                    summary.ignore_edits += edits.len();
                }
                Kind::SpeedAlongSpline(_) => summary.spline_speed_writes += 1,
            }
        }
        summary
    }
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    calls: RouteCounts,
    history: History,
}

history!(Routes::grouped_rpcs());
pub use read as read_bytes;

impl Builder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        self.stream
            .observe(event, |packet| self.history.packet(packet, &mut self.calls))
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        self.stream.finish(replay)?;
        let counts = replay
            .wire_counts
            .as_ref()
            .filter(|c| c.routes.groups_rpc_arguments())
            .ok_or(Error::MissingWire)?;
        if counts.get(Route::DeclaredRpc) != &self.calls {
            return Err(Error::Incomplete);
        }
        Ok(self.history)
    }
}
