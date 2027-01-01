#![forbid(unsafe_code)]

//! Opt-in main-stream posture and weapon events. [History] uses replay-local
//! actor numbers only. The accompanying engine summary can contain private data.
//! Times are in replay milliseconds, rounds use native round-start numbers.
//! Ground gait is estimated from planar velocity in cm/s. Speeds below 1
//! are standing, through 320 are walking, and above 320 are running. These
//! are speed bands, not key presses. Downed, rope, airborne and crouch
//! evidence override gait, in that order. The first sample sets a baseline.

mod posture;
mod weapons;

pub use crate::match_flow::Error;
use crate::{classes::Agent, match_flow::timeline::Timeline, rpc};
use vrf_decode::wire::health::field_guid;
use vrf_engine::{MovementMode, ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Posture {
    Standing,
    Walking,
    Running,
    Crouching,
    Airborne,
    RopeAscender,
    Downed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Transition {
    pub time_ms: u32,
    pub round: Option<u32>,
    pub character_net_guid: u32,
    pub player_state_net_guid: Option<u32>,
    pub from_state: Posture,
    pub to_state: Posture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    ReloadStarted,
    /// An observed reload returned to idle or firing.
    ReloadCompleted,
    ReloadInterrupted,
    Equipped,
    Holstered,
    Dropped,
    PickedUp,
    /// One continuous inspect effect play. Repeated effects are retained.
    InspectStarted,
    InspectCancelled,
    /// KillData explicitly marked the kill as triggering a finisher.
    Finisher,
    /// A cosmetic actor opened. Do not count these as additional kills.
    FinisherSpawned,
    /// A continuous finisher effect played on the receiver.
    FinisherEffect,
    /// An ability projectile was unhidden, independent of inventory switches.
    UnhiddenFromHolster,
    /// A levitation zone set its gun-drop timer. This does not imply a drop.
    DropTimer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct WeaponEvent {
    pub time_ms: u32,
    pub round: Option<u32>,
    pub action: Action,
    /// Receiver of the property or RPC, or the opened cosmetic actor.
    pub actor_net_guid: u32,
    pub player_state_net_guid: Option<u32>,
    pub weapon_net_guid: Option<u32>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub transitions: Vec<Transition>,
    pub weapons: Vec<WeaponEvent>,
}

#[derive(Default)]
pub struct Builder {
    timeline: Timeline,
    pub(crate) history: History,
    postures: FxHashMap<u32, posture::State>,
    weapons: weapons::Inventory,
    moves: u64,
    error: Option<Error>,
}
sink!(Builder, History, Error);

pub fn read(data: &[u8]) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
    let builder = Builder::default();
    vrf_engine::ReplayReader::new(builder.requirements()).project(data, builder)
}
pub use read as read_mechanics;

#[cfg(not(target_arch = "wasm32"))]
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
    let builder = Builder::default();
    crate::paths::project(
        vrf_engine::ReplayReader::new(builder.requirements()),
        path,
        builder,
    )
}
#[cfg(not(target_arch = "wasm32"))]
pub use read_path as read_mechanics_path;

fn component<'a>(schema: PacketSchema<'a>, row: &FieldRecord) -> Option<&'a str> {
    let id = row.object_net_guid?;
    let (name, outer) = schema.guid(id)?;
    (id != 0 && id != row.actor_net_guid && outer == Some(row.actor_net_guid)).then_some(name)
}

impl Builder {
    pub fn requirements(&self) -> ReadOptions {
        ReadOptions::default().with_movement(MovementMode::Rows)
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            self.timeline.enter(event)?;
            if let ReplayEvent::Records(rows) = event {
                if rows.movement.len() as u64 != rows.movement_count {
                    return Err(Error::Movement);
                }
                self.moves = self
                    .moves
                    .checked_add(rows.movement_count)
                    .ok_or(Error::Movement)?;
                self.packet(*rows);
            }
            Ok(())
        })
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) {
        for row in rows.fields {
            self.timeline.observe_link(rows.schema, row);
            let Some(name) = row.field_name.as_deref() else {
                continue;
            };
            match name {
                "ReplicatedMovementMode" | "bCrouchHeld" => self.posture(rows.schema, row),
                "MulticastStartDownedTimer.DownedTimeLimit"
                | "MulticastUnpauseDownedTimer"
                | "MulticastPauseDownedTimer"
                | "MulticastEndDownedTimer"
                | "DownedTimerState" => self.downed(rows.schema, row),
                "MulticastPlayContinuousEffect.EffectContainer" => self.cue(rows.schema, row),
                vrf_records::UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME
                    if row.group_path.as_ref() == "DropGunsTimer" =>
                {
                    self.weapon(rows.schema, row)
                }
                "Owner"
                | "Instigator"
                | "CurrentState"
                | "NewCurrentEquippable"
                | "CancelInspect_Multicast"
                | "MulticastUnhideFromHolster"
                | "MulticastSetTimerDuration.NewDuration" => self.weapon(rows.schema, row),
                _ => {}
            }
        }
        self.finishers(rows);
        for m in rows.movement {
            self.movement(m);
        }
    }

    fn cue(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        const PARAMS: &str =
            "/Script/ShooterGame.EffectManagerComponent:MulticastPlayContinuousEffect";
        if row.group_path.as_ref() != "/Script/ShooterGame.EffectManagerComponent_ClassNetCache"
            || row.compatible_checksum != Some(2_464_220_081)
        {
            return;
        }
        let Some(asset) = field_guid(row).ok().and_then(|id| rpc::asset(schema, id)) else {
            return;
        };
        let Some(name) = asset
            .rsplit('/')
            .next()
            .and_then(|s| s.strip_prefix("FXC_"))
        else {
            return;
        };
        if !(name.starts_with("Ascender_")
            || name.contains("_Inspect")
            || name.contains("Finisher"))
        {
            return;
        }
        if component(schema, row) != Some("EffectManager")
            || !rpc::argument(schema, row, PARAMS, 0, "EffectContainer", 2_464_220_081)
            || self.timeline.stream.actors.class_at(row).is_none()
        {
            return;
        }
        let id = row.actor_net_guid;
        match name {
            "Ascender_Attach" | "Ascender_OnRope" | "Ascender_MoveUp" | "Ascender_MoveDown"
            | "Ascender_Detach" => {
                if self
                    .timeline
                    .class(id, row.packet_id)
                    .and_then(Agent::from_character_class)
                    .is_some()
                {
                    self.change(id, row.packet_id, row.time_ms, |s| {
                        s.rope = name != "Ascender_Detach"
                    });
                }
            }
            _ if name.contains("Finisher") => self.action(row, Action::FinisherEffect, id, None),
            _ if name.contains("_Inspect") => self.inspect(row, Action::InspectStarted),
            _ => {}
        }
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        self.timeline.check(replay, self.error)?;
        if self.moves != replay.movement_rows {
            return Err(Error::Movement);
        }
        for t in &mut self.history.transitions {
            t.round = self.timeline.round(t.time_ms);
        }
        for e in &mut self.history.weapons {
            e.round = self.timeline.round(e.time_ms);
        }
        Ok(self.history)
    }
}
