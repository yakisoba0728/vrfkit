#![forbid(unsafe_code)]

//! Methods whose parameters vary by build, including inherited spellings,
//! default omissions and repeated equippable arguments.

use super::{ArrayUpdate, FVector, MethodCall, ParameterValue, Value};
use crate::{
    FRotator,
    wire::{VoiceRequest, reflection::Name},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectKey<'a> {
    pub effect_id: i64,
    pub source_id: &'a Name,
    pub local: bool,
    pub transient: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum EffectPose<'a> {
    Location {
        position: FVector,
        rotation: FRotator,
    },
    Transform {
        rotation_xyz: FVector,
        translation: FVector,
        scale: FVector,
        socket: Option<&'a Name>,
    },
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct EffectCommand<'a> {
    pub method: &'static str,
    pub manager: Option<u32>,
    pub container: Option<u32>,
    pub wait_on_actor: u32,
    pub id: Option<EffectKey<'a>>,
    pub pose: Option<EffectPose<'a>>,
    pub floats: Option<&'a ArrayUpdate>,
    pub vectors: Option<&'a ArrayUpdate>,
    pub objects: Option<&'a ArrayUpdate>,
    pub local_only: Option<bool>,
    pub triggering_controller: Option<u32>,
    pub alliance_filter: Option<u8>,
    pub start_movement_time: Option<f32>,
    pub timestamp: Option<f32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifeParticipants {
    Players { damager: Option<u32>, downed: u32 },
    Characters { damager: u32, downed: u32 },
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct LifePoint<'a> {
    pub component: u32,
    pub bone: &'a Name,
    pub wall_penetration: bool,
    pub falloff_multiplier: f32,
    pub direction: FVector,
    pub impact_location: FVector,
    pub impact_normal: FVector,
    pub bone_relative_location: FVector,
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct LifeNotice<'a> {
    pub method: &'static str,
    pub participants: LifeParticipants,
    pub damage_taken: f32,
    pub damage_dealt: f32,
    pub killed_target: bool,
    pub alive_after_damage: bool,
    pub instigator: u32,
    pub causer: u32,
    pub origin: FVector,
    pub equippable: u32,
    pub second_equippable: Option<u32>,
    pub icon_override: Option<u32>,
    pub damage_type: u32,
    pub changes: Option<&'a ArrayUpdate>,
    pub instigator_pawn: u32,
    pub damager_player_state: u32,
    pub kill_credit_player_state: Option<u32>,
    pub regional_damage: u8,
    pub character: u32,
    pub net_timestamp: f32,
    pub respawn_number: i32,
    pub change_index: i32,
    pub victim_respawn_number: i32,
    pub zoomed: bool,
    pub in_focus_mode: bool,
    pub point: Option<LifePoint<'a>>,
    pub recovers_instantly: Option<bool>,
    pub kills_for_downer: Option<i32>,
    pub kills_for_downed: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct VoiceLine<'a> {
    pub request: VoiceRequest,
    pub event: u32,
    pub priority: u8,
    pub to_self: Option<bool>,
    pub to_allies: Option<bool>,
    pub to_enemies: Option<bool>,
    pub to_specific_allies: Option<bool>,
    pub queue_timeout: Option<f64>,
    pub must_be_in_range_to_start: Option<f64>,
    pub switches: Option<&'a ArrayUpdate>,
    pub waits_on_announcer: Option<bool>,
    pub initial_delay: Option<f64>,
    pub random_seed: i32,
    pub wait_on_character: Option<u32>,
    pub specific_allies: Option<&'a ArrayUpdate>,
}

impl MethodCall {
    fn name_value(&self, name: &str) -> Option<&Name> {
        let Value::Name(v) = self.scalar_named(name)? else {
            return None;
        };
        Some(v)
    }

    fn key(&self) -> Option<EffectKey<'_>> {
        Some(EffectKey {
            effect_id: self.id("EffectID")?,
            source_id: self.name_value("SourceID")?,
            local: self.flag("bLocalEffect")?,
            transient: self.flag("bTransient")?,
        })
    }

    fn transform(&self) -> Option<EffectPose<'_>> {
        let socket = match self.scalar_named("AttachSocket") {
            None => None,
            Some(Value::Name(n)) => Some(n),
            _ => return None,
        };
        Some(EffectPose::Transform {
            rotation_xyz: self.vector("249")?,
            translation: self.vector("Translation")?,
            scale: self.vector("Scale3D")?,
            socket,
        })
    }

    pub fn effect(&self) -> Option<EffectCommand<'_>> {
        let method = self.method.name;
        let (pose, id) = match method {
            "MulticastPlayContinuousEffect" | "MulticastPlayContinuousEffectFromClient" => {
                (Some(self.transform()?), Some(self.key()?))
            }
            "MulticastPlayOneShotEffect" | "MulticastPlayOneShotEffectFromClient" => {
                (Some(self.transform()?), None)
            }
            "ClientPlayOneShotEffectAtLocation"
            | "ReplayPlayOneShotEffectAtLocation"
            | "ReplayRecordContinuousEffect"
            | "ReplayRecordOneShotEffect" => (
                Some(EffectPose::Location {
                    position: self.vector("248")?,
                    rotation: self.rotation("249")?,
                }),
                None,
            ),
            "MulticastUpdateContinuousEffect" => (None, Some(self.key()?)),
            _ => return None,
        };
        Some(EffectCommand {
            method,
            pose,
            id,
            manager: self.guid("EffectManagerComponent"),
            container: self.guid("EffectContainer"),
            wait_on_actor: self.guid("WaitOnReplicationActor")?,
            floats: self.array_named("FloatValues"),
            vectors: self.array_named("VectorValues"),
            objects: self.array_named("ObjectValues"),
            local_only: self.flag("bLocalOnly"),
            triggering_controller: self.guid("ClientControllerThatTriggered"),
            alliance_filter: self.code("AllianceFilter"),
            start_movement_time: self.float("StartMovementTime"),
            timestamp: self.float("TimeStamp"),
        })
    }

    pub fn voice_line(&self) -> Option<VoiceLine<'_>> {
        let (request, range, switches) = match self.method.name {
            "TriggerVOLineToTeam" => (
                VoiceRequest::ToTeam,
                "MustBeInRangeToStart",
                "AKSwitchArray",
            ),
            "TriggerVOLineToAll" => (
                VoiceRequest::ToAll,
                "Must Be in Range to Start",
                "AkSwitchArray",
            ),
            _ => return None,
        };
        Some(VoiceLine {
            request,
            event: self.guid("Event")?,
            priority: self.code("Priority")?,
            to_self: self.flag("ToSelf"),
            to_allies: self.flag("ToAllies"),
            to_enemies: self.flag("ToEnemies"),
            to_specific_allies: self.flag("ToSpecificAllies"),
            queue_timeout: self.double("QueueTimeout"),
            must_be_in_range_to_start: self.double(range),
            switches: self.array_named(switches),
            waits_on_announcer: self.flag("WaitsOnAnnouncer"),
            initial_delay: self.double("InitialDelay"),
            random_seed: self.int("RandomSeed")?,
            wait_on_character: self.guid("WaitOnCharacter"),
            specific_allies: self.array_named("SpecificAllies"),
        })
    }

    fn life_point(&self) -> Option<LifePoint<'_>> {
        Some(LifePoint {
            component: self.guid("DamagedComponent")?,
            bone: self.name_value("DamagedBone")?,
            wall_penetration: self.flag("bIsWallPenetration")?,
            falloff_multiplier: self.float("FalloffMultiplier")?,
            direction: self.normal("DamageDirection")?,
            impact_location: self.vector("DamageImpactLocation")?,
            impact_normal: self.normal("DamageImpactNormal")?,
            bone_relative_location: self.vector("DamageImpactBoneRelativeLocation")?,
        })
    }

    pub fn life_notification(&self) -> Option<LifeNotice<'_>> {
        let method = self.method.name;
        let point = match method {
            "MulticastReceivePlayerTemporaryDeathEvent_Base"
            | "MulticastReceivePlayerDownedEvent_Base" => None,
            "MulticastReceivePlayerTemporaryDeathEvent_Point"
            | "MulticastReceivePlayerDownedEvent_Point" => Some(self.life_point()?),
            _ => return None,
        };
        let participants = if let Some(downed) = self.guid("DownedCharacter") {
            LifeParticipants::Characters {
                damager: self.guid("DamagerCharacter")?,
                downed,
            }
        } else {
            LifeParticipants::Players {
                damager: self.guid("DamagerPlayer"),
                downed: self.guid("DownedPlayer")?,
            }
        };
        let second_equippable = match self.named("EquippableUsed").nth(1).map(|v| &v.value) {
            None => None,
            Some(ParameterValue::Scalar(Value::NetGuid(id))) => Some(*id),
            _ => return None,
        };
        Some(LifeNotice {
            method,
            point,
            participants,
            second_equippable,
            damage_taken: self.float("DamageTaken")?,
            damage_dealt: self.float("DamageDealt")?,
            killed_target: self.flag("bDamageKilledTarget")?,
            alive_after_damage: self.flag("bAliveAfterDamage")?,
            instigator: self.guid("EventInstigator")?,
            causer: self.guid("DamageCauser")?,
            origin: self.vector("DamageOrigin")?,
            equippable: self.guid(9)?,
            icon_override: self.guid("DamageIconOverride"),
            damage_type: self.guid("DamageType")?,
            changes: self.array_named("LifeChangeEvents"),
            instigator_pawn: self.guid("EventInstigatorPawn")?,
            damager_player_state: self.guid("DamagerPlayerState")?,
            kill_credit_player_state: self.guid("KillCreditPlayerState"),
            regional_damage: self.code("RegionalDamage")?,
            character: self.guid("Character")?,
            net_timestamp: self.float("NetTimestamp")?,
            respawn_number: self.int("RespawnNumber")?,
            change_index: self.int("LifeChangeEventIndex")?,
            victim_respawn_number: self.int("VictimRespawnNumber")?,
            zoomed: self.flag("bEquippableUsedZoomed")?,
            in_focus_mode: self.flag("bEquippableUsedInFocusMode")?,
            recovers_instantly: self.flag("bRecoversInstantly"),
            kills_for_downer: self.int("KillsForDowner"),
            kills_for_downed: self.int("KillsForDowned"),
        })
    }
}
