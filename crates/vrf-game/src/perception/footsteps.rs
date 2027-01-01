#![forbid(unsafe_code)]

//! Opt-in main-stream footsteps, jump launches and landings.
//!
//! Matches the [ValorantReplayParser footstep enricher](https://github.com/michel-giehl/ValorantReplayParser/tree/main/src/Replay.Valorant.Events/Footsteps).
//! Only decoded `ClientPlayOneShotEffectAtLocation` calls qualify. Events
//! retain physical field order, including ties and clock regressions. No
//! timing, movement or proximity heuristics are used.
//!
//! Use [read] or native `read_path` for a dedicated traversal. To share a traversal,
//! include [FootstepObserver::requirements] in the reader's options, pass
//! each event to [FootstepObserver::observe] and call [FootstepObserver::finish]
//! with the same reader's summary. Checkpoints are independent and ignored.
//!
//! The history can contain private subjects and replay-supplied paths.
//! Use [FootstepHistory::to_redacted_json] for sharing.

mod players;
mod report;

use crate::projection;
use players::Players;
use vrf_data::BuildId;
use vrf_decode::{
    Route, Routes, Value,
    wire::{
        RouteCounts,
        reflection::{EffectPose, EffectWrite, MethodCall},
    },
};
use vrf_engine::{RecordOrder, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, PacketSchema};

/// The three distinct one-shot effect classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FootstepKind {
    Footstep,
    JumpLaunch,
    JumpLand,
}

#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct FootstepEvent {
    pub time_ms: u32,
    /// Zero-based main-stream packet ID.
    pub packet_index: u32,
    /// RPC receiver. The moving character comes from FXC.EffectContext.
    pub actor_net_guid: u32,
    pub object_net_guid: u32,
    pub channel_index: u32,
    pub kind: FootstepKind,
    pub character_net_guid: Option<u32>,
    pub player_state_net_guid: Option<u32>,
    /// One-based rank among subject-bearing states in GUID order, as in vrfview.
    pub player_slot: Option<u8>,
    /// Private account subject known when the call was received.
    pub subject: Option<String>,
    /// World coordinates in X, Y, Z order.
    pub location: Option<[f64; 3]>,
    /// Pitch, yaw and roll in degrees.
    pub rotation: Option<[f64; 3]>,
    /// FXC.Material, without conversion to a surface name.
    pub surface: Option<f32>,
    pub intensity: Option<f32>,
    pub start_movement_time: Option<f32>,
    /// Package-map class path resolved at the event packet.
    pub effect_container: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FootstepCounts {
    pub footsteps: usize,
    pub jump_launches: usize,
    pub jump_lands: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct FootstepHistory {
    pub events: Vec<FootstepEvent>,
}

impl FootstepHistory {
    /// Count the current events, including those without a player identity.
    pub fn counts(&self) -> FootstepCounts {
        let mut counts = FootstepCounts::default();
        for event in &self.events {
            match event.kind {
                FootstepKind::Footstep => counts.footsteps += 1,
                FootstepKind::JumpLaunch => counts.jump_launches += 1,
                FootstepKind::JumpLand => counts.jump_lands += 1,
            }
        }
        counts
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unmeasured footstep build")]
    Unsupported,
    #[error("declared RPC capture is missing")]
    MissingWire,
    #[error("incomplete main stream for footstep observations")]
    Incomplete,
    #[error("non-finite replay frame time")]
    Clock,
}

#[derive(Default)]
pub struct FootstepObserver {
    branch: Option<String>,
    order: RecordOrder,
    calls: RouteCounts,
    players: Players,
    history: FootstepHistory,
    error: Option<Error>,
}

// Use the shared reader adapters, including the native seek/prefetch choice.
pub use FootstepHistory as History;
pub use FootstepObserver as Builder;
history!(Routes::only(&[Route::DeclaredRpc]));

impl FootstepObserver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) = projection::enter(&mut self.branch, event, Error::Incomplete)? {
                let build = BuildId::for_branch(branch).ok_or(Error::Unsupported)?;
                self.players = Players::new(build);
            }
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows)?;
            }
            Ok(())
        })
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        if !rows.wire_routes.contains(Route::DeclaredRpc) {
            return Err(Error::MissingWire);
        }
        self.order.record(rows).ok_or(Error::Incomplete)?;
        let mut end = 0;
        for obs in rows.wire_values.ok_or(Error::MissingWire)? {
            if obs.route != Route::DeclaredRpc {
                continue;
            }
            let source = obs.source(rows.fields).ok_or(Error::Incomplete)?;
            if obs.fields.start < end {
                return Err(Error::Incomplete);
            }
            // Interleave property updates and RPCs. A possession later in
            // this packet must never change an already emitted event.
            self.players
                .track(rows.schema, &rows.fields[end..obs.fields.start]);
            end = obs.fields.end;
            self.calls.observe(source, &obs.value);
            if let Ok(Value::DeclaredRpc(call)) = &obs.value {
                if let Some(mut event) = decode(rows.schema, source, call) {
                    self.players.attribute(&mut event);
                    self.history.events.push(event);
                }
            }
        }
        self.players.track(rows.schema, &rows.fields[end..]);
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<FootstepHistory, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let counts = replay
            .wire_counts
            .as_ref()
            .filter(|c| c.routes.contains(Route::DeclaredRpc))
            .ok_or(Error::MissingWire)?;
        if self.branch.as_deref() != Some(projection::branch(replay))
            || !self
                .order
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
            || counts.get(Route::DeclaredRpc) != &self.calls
        {
            return Err(Error::Incomplete);
        }
        self.players.assign_slots(&mut self.history.events);
        Ok(self.history)
    }
}

fn container(schema: PacketSchema<'_>, id: u32) -> Option<(FootstepKind, String)> {
    let (name, parent) = schema.guid(id)?;
    let (package, class) = match parent {
        Some(outer) => {
            let (path, None) = schema.guid(outer)? else {
                return None;
            };
            (path, name)
        }
        None => name.rsplit_once('.')?,
    };
    if package.is_empty() {
        return None;
    }
    let kind = match class {
        "FXC_Footstep_C" => FootstepKind::Footstep,
        "FXC_JumpLaunch_C" => FootstepKind::JumpLaunch,
        "FXC_JumpLand_C" => FootstepKind::JumpLand,
        _ => return None,
    };
    Some((kind, format!("{package}.{class}")))
}

fn tagged<T>(
    schema: PacketSchema<'_>,
    mut entries: impl Iterator<Item = EffectWrite<T>>,
    tag: &str,
) -> Option<T> {
    entries
        .find(|entry| {
            entry
                .tag_index
                .and_then(|i| schema.field("NetworkGameplayTagNodeIndex", i))
                == Some((tag, 0))
        })?
        .value
}

fn decode(
    schema: PacketSchema<'_>,
    source: &[FieldRecord],
    call: &MethodCall,
) -> Option<FootstepEvent> {
    if call.method.name != "ClientPlayOneShotEffectAtLocation" {
        return None;
    }
    let first = source.first()?;
    let object_net_guid = first.object_net_guid?;
    if first.group_path.as_ref() != call.method.receiver
        || first.handle != call.method.handle
        || schema.guid(object_net_guid)
            != Some(("LocationalEffectManager", Some(first.actor_net_guid)))
    {
        return None;
    }
    let effect = call.effect()?;
    let (kind, path) = container(schema, effect.container?)?;
    let EffectPose::Location { position, rotation } = effect.pose? else {
        return None;
    };
    let float = |name| tagged(schema, effect.floats?.effect_floats()?, name);
    let character_net_guid = effect
        .objects
        .and_then(|array| tagged(schema, array.effect_objects()?, "FXC.EffectContext"));
    Some(FootstepEvent {
        time_ms: first.time_ms,
        packet_index: first.packet_id,
        actor_net_guid: first.actor_net_guid,
        object_net_guid,
        channel_index: first.channel_index,
        kind,
        character_net_guid,
        player_state_net_guid: None,
        subject: None,
        player_slot: None,
        location: Some(position.to_array()),
        rotation: Some([rotation.pitch, rotation.yaw, rotation.roll].map(f64::from)),
        surface: float("FXC.Material"),
        intensity: float("FXC.Intensity"),
        start_movement_time: effect.start_movement_time,
        effect_container: Some(path),
    })
}
