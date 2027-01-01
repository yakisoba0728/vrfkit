#![forbid(unsafe_code)]

//! Persistent environmental effects can have multiple stops. Preserve
//! every validated stop in order and expose the first as a convenience.
use super::{
    Command, Field, History, Reading,
    commands::{Collector, Cue},
};
use crate::{actors::Actors, counters::Position, projection::one};

pub(super) const BOT: &str = "/Game/Characters/Killjoy/S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot.Pawn_Killjoy_Q_StealthAlarmbot_C";
pub(super) const CLOUD: &str = "/Game/Characters/Pandemic/S0/Ability_4/GameObject_Pandemic_4_SmokeZone.GameObject_Pandemic_4_SmokeZone_C";
pub(super) const SLOW: &str = "/Game/Characters/Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production.Patch_Thorne_4_SlowField_Production_C";
pub(super) const PHOENIX: &str = "/Game/Characters/Phoenix/S0/Ability_4/Production/NewMolotov/Patch_Phoenix_MolotovFire.Patch_Phoenix_MolotovFire_C";
pub(super) const SARGE: &str = "/Game/Characters/Sarge/S0/Ability_Molotov/Patch_Sarge_Q_Molotov_Production.Patch_Sarge_Q_Molotov_Production_C";
pub(super) const DEADEYE: &str =
    "/Game/Characters/Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large.Patch_Deadeye_E_Slow_Large_C";
pub(super) const AGGROBOT: &str = "/Game/Characters/AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch.Patch_Aggrobot_C_ExplodeyPatch_C";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoopKind {
    StealthArmed,
    PoisonCloud,
    Phoenix,
    Sarge,
    Deadeye,
    Aggrobot,
    Thorne,
}
impl LoopKind {
    fn checked(class: &str, cue: Cue, initial: bool) -> Option<Self> {
        Some(match (class, cue, initial) {
            (BOT, Cue::Stealth, false) => Self::StealthArmed,
            (CLOUD, Cue::Cloud, true) => Self::PoisonCloud,
            (PHOENIX, Cue::Phoenix, true) => Self::Phoenix,
            (SARGE, Cue::Sarge, true) => Self::Sarge,
            (DEADEYE, Cue::Deadeye, true) => Self::Deadeye,
            (AGGROBOT, Cue::Aggrobot, false) => Self::Aggrobot,
            (SLOW, Cue::Thorne, false) => Self::Thorne,
            _ => return None,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    pub at: Position,
    pub movement_time: Option<f32>,
    pub code: Option<u8>,
}
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Loop {
    pub kind: LoopKind,
    pub anchor: Command,
    pub effect_id: i64,
    pub initial: bool,
    pub start_time_stamp: Option<f32>,
    pub context_actor: Option<u32>,
    pub duration_setting: Option<f32>,
    pub stop: Option<Stop>,
    pub repeated_stops: Vec<Stop>,
}
impl Collector {
    pub fn loops(&self, actors: &Actors) -> Vec<Loop> {
        let mut result = self
            .effects
            .values()
            .filter_map(|entry| {
                let start = entry.anchor?;
                if entry.plays + entry.initial + entry.client != 1 {
                    return None;
                }
                let first = start.point.first;
                let sender = first.source;
                let actor = actors
                    .get(sender.actor_net_guid)
                    .filter(|a| a.active(sender))?;
                let kind = LoopKind::checked(&actor.class, start.cue, start.initial)?;
                let mut stops = entry.commands.iter().filter_map(|end| {
                    let at = end.point.first;
                    if entry.stops != entry.commands.len()
                        || end.key != start.key
                        || !actor.active(at.source)
                        || at.source.actor_net_guid != sender.actor_net_guid
                        || at.source.object_net_guid != sender.object_net_guid
                        || !first.precedes(at)
                        || start.point.last_row >= at.field_row_ordinal
                    {
                        return None;
                    }
                    Some(Stop {
                        at,
                        movement_time: end.point.movement_time,
                        code: end.code,
                    })
                });
                Some(Loop {
                    kind,
                    anchor: start.point,
                    effect_id: start.key.effect_id,
                    initial: start.initial,
                    start_time_stamp: start.timestamp,
                    context_actor: start.actor_context,
                    duration_setting: start.duration,
                    stop: stops.next(),
                    repeated_stops: stops.collect(),
                })
            })
            .collect::<Vec<_>>();
        result.sort_by_key(|v| v.anchor.first.field_row_ordinal);
        result
    }
}
impl History {
    pub fn command_stops(&self) -> impl Iterator<Item = (&Reading, &Loop)> {
        self.readings.iter().filter_map(|row| {
            if !matches!(
                row.field,
                Field::BeginFadeOut | Field::MulticastBeginDissipate | Field::DestroySmoke
            ) {
                return None;
            }
            let event = one(self.loops.iter().filter(|span| {
                span.anchor.first.source.actor_net_guid == row.at.source.actor_net_guid
                    && span.anchor.first.precedes(row.at)
                    && span.stop.is_some_and(|stop| {
                        stop.at.source.time_ms == row.at.source.time_ms && row.at.precedes(stop.at)
                    })
            }))?;
            Some((row, event))
        })
    }
}
