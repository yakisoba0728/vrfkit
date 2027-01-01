#![forbid(unsafe_code)]

//! A state change is accepted only for an exact ability, its primary
//! EquippableStateMachine and a sibling state registered to that same actor.

use super::{
    AgentMechanicKind::{self as Kind, *},
    classify::Receiver,
};
use vrf_data::client;
use vrf_decode::{BuildId, Scope, wire::health};
use vrf_records::{FieldRecord, PacketSchema};

const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";

pub(super) fn transition(
    build: BuildId,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    class: &str,
) -> Option<(Receiver, Kind, &'static str)> {
    if row.group_path.as_ref() != MACHINE
        || !crate::counters::declared(schema, row, 2, "CurrentState", 4_056_670_932)
    {
        return None;
    }
    let actor = row.actor_net_guid;
    let machine = row.object_net_guid?;
    if machine == 0
        || machine % 2 != 0
        || machine == actor
        || schema.guid(machine) != Some(("EquippableStateMachine", Some(actor)))
    {
        return None;
    }
    let id = health::field_guid(row).ok()?;
    if id == 0 || id % 2 != 0 || id == actor || id == machine {
        return None;
    }
    let (state, parent) = schema.guid(id)?;
    if parent != Some(actor) {
        return None;
    }
    let spec = client::lookup(class)?;
    if !spec.evidence(build, Scope::Main).opened {
        return None;
    }
    let receiver = Receiver::lookup(spec.path)?;
    let (kind, label) = match (spec.path.rsplit('.').next()?, state) {
        (
            "Ability_Rift_X_PlaceMarkers_WorldTargeting_GlobalWall_C",
            "StateComponent_Rift_X_NavMeshTargeting",
        ) => (MapTargeting, "Star targeting"),
        ("Ability_Rift_X_PlaceMarkers_WorldTargeting_GlobalWall_C", "CastRiftsDelay") => {
            (MapTargeting, "CastRiftsDelay")
        }
        (
            "Ability_Rift_X_PlaceMarkers_WorldTargeting_GlobalWall_C",
            "StateComponent_Rift_X_WallTargeting_FreeTarget",
        ) => (MapTargeting, "Cosmic Divide targeting"),
        (
            "Ability_Rift_X_PlaceMarkers_WorldTargeting_GlobalWall_C",
            "StateComponent_Rift_X_PlaceWall",
        ) => (MapTargeting, "Cosmic Divide placement"),
        (
            "Ability_Rift_4_BlackHole_C"
            | "Ability_Rift_4_BlackHole_WorldTargeting_C"
            | "Ability_Rift_E_TransformRift_Smoke_C"
            | "Ability_Rift_E_TransformRift_Smoke_WorldTargeting_C"
            | "Ability_Rift_Q_FlashBurst_C"
            | "Ability_Rift_Q_FlashBurst_WorldTargeting_C",
            "TimedState_CastTime_Commit",
        ) => (OtherSignature, "Star activation commit"),
        ("Ability_Cable_Q_SoundSensor_C", "LineTargetingState_VerticalDistanceClamp") => {
            (OtherSignature, "Sonic Sensor targeting")
        }
        ("Grenadier_Recharge_Usable_C", "CancelCommitState") => (Revive, "Recharge cancelled"),
        (_, "MapTargetingState") if receiver.tablet() => (MapTargeting, "MapTargetingState"),
        ("Ability_Wraith_X_GlobalTeleport_C", "ChooseTeleportSpot_StateComponent") => {
            (MapTargeting, "ChooseTeleportSpot_StateComponent")
        }
        ("Ability_Wraith_X_GlobalTeleport_C", "EQSState_Return") => (Teleport, "EQSState_Return"),
        ("Ability_Stealth_E_Teleport_C", "TeleportChannelState") => {
            (Teleport, "TeleportChannelState")
        }
        ("Ability_Stealth_E_Teleport_C", "EQSState_FinalDestination") => {
            (Teleport, "EQSState_FinalDestination")
        }
        ("Ability_Stealth_E_Teleport_C", "UpdatedPlacementTargetingState") => {
            (Teleport, "Gatecrash placement targeting")
        }
        ("Ability_Stealth_E_Teleport_C", "WaitForReactivate") => {
            (Teleport, "Gatecrash waiting for reactivation")
        }
        ("Ability_Thorne_X_Resurrect_Production_C", "CorpseTargetingStateComponent") => {
            (Revive, "CorpseTargetingStateComponent")
        }
        ("Ability_Grenadier_X_OverloadPulse_C", "StateComponent_WaitForRecoverFromDowned") => {
            (Revive, "StateComponent_WaitForRecoverFromDowned")
        }
        ("Grenadier_Recharge_Usable_C", "WhileUsingUsableState") => {
            (Revive, "Recharge in progress")
        }
        ("Grenadier_Recharge_Usable_C", "CompleteCommitState") => (Revive, "Recharge committed"),
        ("Equippable_Sequoia_X_ArenaTeleport_C", "State_TeleportIn_PreTeleportDelay") => {
            (DuelArena, "Arena teleport in")
        }
        (
            "Equippable_Sequoia_X_ArenaTeleport_C",
            "State_TeleportOutNonSequoia_Windup" | "State_TeleportOutSequoia_Windup",
        ) => (DuelArena, "Arena teleport out"),
        ("Ability_Paprika_X_FullBendPop_C", "AirBendingState") => {
            (ProjectileRedirect, "AirBendingState")
        }
        ("Ability_Paprika_X_FullBendPop_C", "ProjectileCrushState") => {
            (ProjectileRedirect, "ProjectileCrushState")
        }
        ("Ability_BountyHunter_4_WolfHoundBendable_C", "ActorBending_StateComponent") => {
            (ProjectileRedirect, "ActorBending_StateComponent")
        }
        ("Ability_Guide_Q_PossessableScout_ScoutAbilities_C", "PossessDuration") => {
            (OtherSignature, "Trailblazer possession")
        }
        ("Ability_Wushu_E_Dash_C", "State_Dashing") => (OtherSignature, "State_Dashing"),
        ("Ability_Terra_Q_DoubleDash_C", "DoubleDash_First_ForceModuleState") => {
            (OtherSignature, "First dash")
        }
        ("Ability_Terra_Q_DoubleDash_C", "DoubleDash_Second_ForceModuleState") => {
            (OtherSignature, "Second dash")
        }
        ("Ability_Hunter_X_LaserMulti_C", "LaserActiveTimedState") => {
            (OtherSignature, "LaserActiveTimedState")
        }
        (
            "Ability_Hunter_Q_RevealBolt_Signature_C" | "Ability_Hunter_4_BoltExplosive_C",
            "ChargeBow_Incremental",
        ) => (OtherSignature, "ChargeBow_Incremental"),
        ("Ability_Gumshoe_X_InterrogateV2_C", "CorpseTargetingStateComponent") => {
            (OtherSignature, "Neural Theft targeting")
        }
        ("Ability_Pine_E_RadEater_C", "WaitForArmingCompleteState") => {
            (OtherSignature, "Interceptor arming")
        }
        ("Ability_Nox_Wall_C", "FirstAnchorLineTargetingState") => {
            (OtherSignature, "FirstAnchorLineTargetingState")
        }
        (
            "Ability_Breach_Q_Flash_C" | "Ability_Breach_4_FusionBlast_C",
            "FilteredWallPenetrationTargetingComponent",
        ) => (OtherSignature, "Wall penetration targeting"),
        ("Ability_Clay_X_RocketLauncher_C", "RespondToEventState_FireRocket") => {
            (OtherSignature, "RespondToEventState_FireRocket")
        }
        ("Ability_Q_Aggrobot_SeekerNade_C", "PlacementTargetingState_Bombsite") => {
            (OtherSignature, "Wingman plant targeting")
        }
        ("Ability_Vampire_E_Escape_C", "InvisAndInvulnBuff") => {
            (DismissOrDevour, "Dismiss invisible and invulnerable")
        }
        ("Ability_Vampire_E_Escape_C", "InvulnOnlyBuff") => {
            (DismissOrDevour, "Dismiss invulnerable")
        }
        ("Ability_Smonk_X_ReactiveRes_Engineering_C", "ResurrectCeremonyState") => {
            (SelfRevive, "ResurrectCeremonyState")
        }
        ("Ability_Smonk_X_ReactiveRes_Engineering_C", "RepositioningState") => {
            (SelfRevive, "RepositioningState")
        }
        ("Ability_Smonk_X_ReactiveRes_Engineering_C", "FightingState_WaitForKillOrAssist") => {
            (SelfRevive, "FightingState_WaitForKillOrAssist")
        }
        ("Ability_Wushu_4_Smoke_C", "AirBendingState") => (ProjectileRedirect, "AirBendingState"),
        ("Ability_Guide_E_HawkFlash_C", "ProjectileBending_StateComponent") => {
            (ProjectileRedirect, "ProjectileBending_StateComponent")
        }
        ("Ability_Deadeye_E_Teleporter_Tethers_C", "TimedState_PlaceFirstAnchor") => {
            (Teleport, "TimedState_PlaceFirstAnchor")
        }
        ("Ability_Deadeye_E_Teleporter_Tethers_C", "TimedState_TeleportRecall") => {
            (Teleport, "TimedState_TeleportRecall")
        }
        ("Ability_Wraith_4_Smoke_C", "RespondToEventState_StartCast") => {
            (MapTargeting, "Dark Cover start cast")
        }
        ("Ability_Wraith_4_Smoke_C", "RespondToEventState_IncreasingCharge") => {
            (MapTargeting, "Dark Cover increasing range")
        }
        ("Ability_Wraith_4_Smoke_C", "RespondToEventState_DecreasingCharge") => {
            (MapTargeting, "Dark Cover decreasing range")
        }
        ("Ability_Q_Aggrobot_SeekerNade_C", "Comp_BombDefuseTargeting_StateComponent") => {
            (OtherSignature, "Wingman defuse targeting")
        }
        ("Ability_Q_Aggrobot_SeekerNade_C", "ForwardSeekerCastDelay") => {
            (OtherSignature, "ForwardSeekerCastDelay")
        }
        _ => return None,
    };
    Some((receiver, kind, label))
}
