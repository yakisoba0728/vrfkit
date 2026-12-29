//! Complete requests from the original RPC window. These views preserve
//! sparse arguments and give no verdict about subsequent gameplay or audio.

use super::{ArrayUpdate, MethodCall, ParameterValue, Value};
use crate::wire::{VoiceRequest, reflection::Name};
use vrf_decode::FVector;

/// The first pair of arguments changed between player and character
/// references. A missing damager differs from a transmitted null.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifeParticipants {
    Players { damager: Option<u32>, downed: u32 },
    Characters { damager: u32, downed: u32 },
}

/// Point-specific arguments of a temporary-death or downed notification.
#[derive(Debug, Clone, Copy, PartialEq)]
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

/// A server notification. All object fields are raw NetGUIDs. The two
/// EquippableUsed declarations have different checksums and can co-occur.
#[derive(Debug, Clone, Copy, PartialEq)]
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

/// A request, including the raw event reference. Use the individual
/// VoiceEvent route when the registered Wwise path is required.
#[derive(Debug, Clone, Copy, PartialEq)]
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
    /// Server-cleaned force modules in their original sparse array.
    #[must_use]
    pub fn force_cleanup(&self) -> Option<&ArrayUpdate> {
        if self.method.name != "NetMulticastEnforceEndOfLifeCleanup" {
            return None;
        }
        self.array_named("ModulesCleanedUpByServer")
    }

    /// Match the exact spelling of the two voice request signatures.
    #[must_use]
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
            event: field!(self, "Event", NetGuid)?,
            priority: field!(self, "Priority", Code)?,
            to_self: field!(self, "ToSelf", Flag),
            to_allies: field!(self, "ToAllies", Flag),
            to_enemies: field!(self, "ToEnemies", Flag),
            to_specific_allies: field!(self, "ToSpecificAllies", Flag),
            queue_timeout: field!(self, "QueueTimeout", F64),
            must_be_in_range_to_start: field!(self, range, F64),
            switches: self.array_named(switches),
            waits_on_announcer: field!(self, "WaitsOnAnnouncer", Flag),
            initial_delay: field!(self, "InitialDelay", F64),
            random_seed: field!(self, "RandomSeed", I32)?,
            wait_on_character: field!(self, "WaitOnCharacter", NetGuid),
            specific_allies: self.array_named("SpecificAllies"),
        })
    }

    /// Read the supplied arguments of either base or point notification.
    /// In particular an omitted LifeChangeEvents array is never a clear.
    #[must_use]
    pub fn life_notification(&self) -> Option<LifeNotice<'_>> {
        let method = self.method.name;
        let point = match method {
            "MulticastReceivePlayerTemporaryDeathEvent_Base"
            | "MulticastReceivePlayerDownedEvent_Base" => None,
            "MulticastReceivePlayerTemporaryDeathEvent_Point"
            | "MulticastReceivePlayerDownedEvent_Point" => {
                let Value::Name(bone) = self.scalar_named("DamagedBone")? else {
                    return None;
                };
                Some(LifePoint {
                    component: field!(self, "DamagedComponent", NetGuid)?,
                    bone,
                    wall_penetration: field!(self, "bIsWallPenetration", Flag)?,
                    falloff_multiplier: field!(self, "FalloffMultiplier", F32)?,
                    direction: field!(self, "DamageDirection", Normal)?,
                    impact_location: field!(self, "DamageImpactLocation", Vector)?,
                    impact_normal: field!(self, "DamageImpactNormal", Normal)?,
                    bone_relative_location: field!(
                        self,
                        "DamageImpactBoneRelativeLocation",
                        Vector
                    )?,
                })
            }
            _ => return None,
        };
        let participants = if let Some(downed) = field!(self, "DownedCharacter", NetGuid) {
            LifeParticipants::Characters {
                damager: field!(self, "DamagerCharacter", NetGuid)?,
                downed,
            }
        } else {
            LifeParticipants::Players {
                damager: field!(self, "DamagerPlayer", NetGuid),
                downed: field!(self, "DownedPlayer", NetGuid)?,
            }
        };
        let second_equippable = match self.named("EquippableUsed").nth(1) {
            Some(arg) => match arg.value {
                ParameterValue::Scalar(Value::NetGuid(id)) => Some(id),
                _ => return None,
            },
            None => None,
        };
        Some(LifeNotice {
            method,
            participants,
            damage_taken: field!(self, "DamageTaken", F32)?,
            damage_dealt: field!(self, "DamageDealt", F32)?,
            killed_target: field!(self, "bDamageKilledTarget", Flag)?,
            alive_after_damage: field!(self, "bAliveAfterDamage", Flag)?,
            instigator: field!(self, "EventInstigator", NetGuid)?,
            causer: field!(self, "DamageCauser", NetGuid)?,
            origin: field!(self, "DamageOrigin", Vector)?,
            equippable: arg!(self, 9, NetGuid)?,
            second_equippable,
            icon_override: field!(self, "DamageIconOverride", NetGuid),
            damage_type: field!(self, "DamageType", NetGuid)?,
            changes: self.array_named("LifeChangeEvents"),
            instigator_pawn: field!(self, "EventInstigatorPawn", NetGuid)?,
            damager_player_state: field!(self, "DamagerPlayerState", NetGuid)?,
            kill_credit_player_state: field!(self, "KillCreditPlayerState", NetGuid),
            regional_damage: field!(self, "RegionalDamage", Code)?,
            character: field!(self, "Character", NetGuid)?,
            net_timestamp: field!(self, "NetTimestamp", F32)?,
            respawn_number: field!(self, "RespawnNumber", I32)?,
            change_index: field!(self, "LifeChangeEventIndex", I32)?,
            victim_respawn_number: field!(self, "VictimRespawnNumber", I32)?,
            zoomed: field!(self, "bEquippableUsedZoomed", Flag)?,
            in_focus_mode: field!(self, "bEquippableUsedInFocusMode", Flag)?,
            point,
            recovers_instantly: field!(self, "bRecoversInstantly", Flag),
            kills_for_downer: field!(self, "KillsForDowner", I32),
            kills_for_downed: field!(self, "KillsForDowned", I32),
        })
    }
}
