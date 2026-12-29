//! A continuous effect can start in an initial snapshot or a named play.
//! Stop commands retain the complete ID and manager. Repeats are independent.
use super::{
    Command, Field, History, Reading,
    commands::{Collector, Cue},
};
use crate::gameplay::{actors::Actors, counters::Position};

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

pub(super) const BOT: &str = "/Game/Characters/Killjoy/S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot.Pawn_Killjoy_Q_StealthAlarmbot_C";
pub(super) const CLOUD: &str = "/Game/Characters/Pandemic/S0/Ability_4/GameObject_Pandemic_4_SmokeZone.GameObject_Pandemic_4_SmokeZone_C";
pub(super) const SLOW: &str = "/Game/Characters/Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production.Patch_Thorne_4_SlowField_Production_C";
pub(super) const PHOENIX: &str = "/Game/Characters/Phoenix/S0/Ability_4/Production/NewMolotov/Patch_Phoenix_MolotovFire.Patch_Phoenix_MolotovFire_C";
pub(super) const SARGE: &str = "/Game/Characters/Sarge/S0/Ability_Molotov/Patch_Sarge_Q_Molotov_Production.Patch_Sarge_Q_Molotov_Production_C";
pub(super) const DEADEYE: &str =
    "/Game/Characters/Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large.Patch_Deadeye_E_Slow_Large_C";
pub(super) const AGGROBOT: &str = "/Game/Characters/AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch.Patch_Aggrobot_C_ExplodeyPatch_C";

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
    /// Literal FXC.EffectContext reference. No ownership is implied.
    pub context_actor: Option<u32>,
    /// Literal FXC.Duration in seconds. Only an observed stop supplies an end.
    pub duration_setting: Option<f32>,
    pub stop: Option<Stop>,
    pub repeated_stops: Vec<Stop>,
}

impl Collector {
    pub fn loops(&self, actors: &Actors) -> Vec<Loop> {
        let mut accepted = Vec::new();
        for c in self.effects.values() {
            let Some(a) = c.anchor else {
                continue;
            };
            if matches!(a.cue, Cue::Blind(_)) || c.plays + c.initial + c.client != 1 {
                continue;
            }
            let at = a.point.first;
            let gx = at.source;
            let Some(actor) = actors.get(gx.actor_net_guid).filter(|a| a.active(gx)) else {
                continue;
            };
            let Some(kind) = LoopKind::checked(&actor.class, a.cue, a.initial) else {
                continue;
            };
            let mut ordered = c.commands.iter().filter_map(|s| {
                let p = s.point.first;
                (c.stops == c.commands.len()
                    && s.key == a.key
                    && actor.active(p.source)
                    && p.source.actor_net_guid == gx.actor_net_guid
                    && p.source.object_net_guid == gx.object_net_guid
                    && at.precedes(p)
                    && a.point.last_row < p.field_row_ordinal)
                    .then_some(Stop {
                        at: p,
                        movement_time: s.point.movement_time,
                        code: s.code,
                    })
            });
            accepted.push(Loop {
                kind,
                anchor: a.point,
                effect_id: a.key.id,
                initial: a.initial,
                start_time_stamp: a.timestamp,
                context_actor: a.actor_context,
                duration_setting: a.duration,
                stop: ordered.next(),
                repeated_stops: ordered.collect(),
            });
        }
        accepted.sort_by_key(|s| s.anchor.first.field_row_ordinal);
        accepted
    }
}

impl History {
    /// Independent manager stops after a named command in the same millisecond.
    pub fn command_stops(&self) -> impl Iterator<Item = (&Reading, &Loop)> {
        self.readings.iter().filter_map(move |r| {
            if !matches!(
                r.field,
                Field::BeginFadeOut | Field::MulticastBeginDissipate | Field::DestroySmoke
            ) {
                return None;
            }
            let mut options = self.loops.iter().filter(|e| {
                e.anchor.first.source.actor_net_guid == r.at.source.actor_net_guid
                    && e.anchor.first.precedes(r.at)
                    && e.stop.is_some_and(|s| {
                        s.at.source.time_ms == r.at.source.time_ms && r.at.precedes(s.at)
                    })
            });
            let single = options.next()?;
            options.next().is_none().then_some((r, single))
        })
    }
}
