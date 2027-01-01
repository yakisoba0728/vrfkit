#![forbid(unsafe_code)]

//! All strings here are matched *after* exact actor catalog and wire checks.
//! A short asset name alone is never used to identify an agent.
use super::AgentMechanicKind::{self as Kind, *};
use vrf_data::client::{
    self,
    Agent::{self, *},
};

#[derive(Clone, Copy)]
pub(super) struct Receiver {
    pub agent: Agent,
    pub path: &'static str,
}

impl Receiver {
    pub fn lookup(class: &str) -> Option<Self> {
        if let Some(body) = client::body(class) {
            return Some(Self {
                agent: body.agent,
                path: body.path,
            });
        }
        let spec = client::lookup(class)?;
        Some(Self {
            agent: spec.live?.agent,
            path: spec.path,
        })
    }

    fn asset(self) -> &'static str {
        self.path.rsplit('.').next().unwrap_or_default()
    }

    pub fn tablet(self) -> bool {
        matches!(
            self.asset(),
            "Ability_Sarge_4_MapTargetSmoke_Production_C"
                | "Ability_Sarge_X_OrbitalStrike_C"
                | "Ability_Wraith_X_GlobalTeleport_C"
                | "Ability_Iris_E_MT_Smoke_Production_C"
                | "Ability_Cashew_E_Airstrike_C"
                | "Ability_Cashew_X_Airstrike_C"
                | "Ability_Smonk_E_MapTargetSmokeV2_C"
                | "Ability_Smonk_E_PostDeath_C"
        )
    }

    // Only transient actors with a specific gameplay meaning. Opening an
    // inventory ability at round start is not evidence that it was used.
    pub fn opening(self) -> Option<(Kind, &'static str)> {
        Some(match self.asset() {
            "GameObject_Cashew_E_MapMissileMarker_C"
            | "GameObject_Cashew_E_MapMissileMarker_SecondRocket_C" => {
                (MapTargeting, "MapMissileMarker opened")
            }
            "Rift_TargetingForm_PC_C" => (MapTargeting, "Astral form opened"),
            "GameObject_Rift_X_Markers_C" => (MapTargeting, "Rift marker opened"),
            "GameObject_Rift_E_SmokeZone_C" | "GameObject_Rift_E_SmokeZone_Fake_C" => {
                (OtherSignature, "Nebula zone opened")
            }
            "GameObject_Rift_Q_FlashBurst_C" | "GameObject_Rift_4_BlackHole_C" => {
                (OtherSignature, "Star effect opened")
            }
            "Zone_Wraith_4_Smoke_C" => (OtherSignature, "Dark Cover opened"),
            "Intention_Wraith_X_GlobalTeleport_C" => (Teleport, "Teleport intention opened"),
            "GameObject_Vampire_Q_Heal_HealPool_AutoActivate_C"
            | "GameObject_Vampire_Q_Heal_HealPool_AutoActivate_Parent_C"
            | "GameObject_Vampire_Q_Heal_HealPool_High_C"
            | "GameObject_Vampire_Q_Heal_HealPool_Parent_C" => {
                (DismissOrDevour, "Heal pool opened")
            }
            "Pawn_Stealth_4_Decoy_V2_C" | "Pawn_Stealth_4_Decoy_V2_Activatable_C" => {
                (OtherSignature, "Fakeout decoy opened")
            }
            "Pawn_Stealth_E_TeleporterMoving_C"
            | "Pawn_Stealth_E_TeleporterMoving_FakeTP_C"
            | "Pawn_Stealth_E_TeleporterStationary_FakeTP_C" => {
                (Teleport, "Gatecrash tether opened")
            }
            "GameObject_Sequoia_E_Shield_C" => (OtherSignature, "Double Tap shield opened"),
            "Actor_Sequoia_X_StandardArena_C" => (DuelArena, "Arena opened"),
            "GameObject_Hunter_Q_SonarPing_C" => (OtherSignature, "Recon pulse opened"),
            "Pawn_Killjoy_E_Turret_C"
            | "Pawn_Killjoy_Q_StealthAlarmbot_C"
            | "GameObject_Killjoy_X_Bomb_C" => (OtherSignature, "Deployable opened"),
            _ => return None,
        })
    }

    pub fn call(self, name: &str, component: Option<&str>) -> Option<Kind> {
        Some(match (self.agent, name) {
            (
                _,
                "MulticastRespondToValidMapClick"
                | "MulticastRespondToValidSingleMapClick"
                | "MulticastClearClickedLocations"
                | "MulticastStopClickedLocationsFXCs"
                | "ClientMapClosed",
            ) if self.tablet() => MapTargeting,
            (Rift, "SetRotation" | "MulticastDeactivateRift") => MapTargeting,
            (Cashew, "Trigger Zone Warning" | "Enable Minimap Tell")
            | (
                Terra,
                "MulticastClientDisableWarningZone" | "MulticastClientUpdateWarningZoneSize",
            )
            | (Cable, "Flash Warning Area") => ZoneWarning,
            (
                Paprika,
                "MulticastStartPostRedirectCosmeticTrail"
                | "MulticastStartCosmeticLerp"
                | "DetachProjectileForRedirect"
                | "HideRedirectGuides"
                | "SetProjectileStopped",
            ) => ProjectileRedirect,
            (
                Guide | Wushu | BountyHunter | Paprika | Phoenix | Mage,
                "Event OnStopEvent" | "MulticastForceRespondToActorEvent",
            ) if matches!(component, Some("AirBendingState" | "BendingState"))
                || self.asset() == "Ability_Guide_E_HawkFlash_C" =>
            {
                ProjectileRedirect
            }
            (
                Cable,
                "StartRescueMission"
                | "Multicast Caged Player Died"
                | "Multicast Try Release Cage"
                | "Multicast Target Captured"
                | "Multicast Target Missed",
            ) => CocoonRescue,
            (Phoenix, "Multicast Death Prevented" | "MulticastSucceedState")
                if matches!(
                    component,
                    Some("PreventDeathState" | "SelfResFindTeleportLocationState")
                ) =>
            {
                SelfRevive
            }
            (Smonk, "MulticastKillOrAssist")
                if component == Some("FightingState_WaitForKillOrAssist") =>
            {
                SelfRevive
            }
            (Sequoia, "MulticastCallTimerRefreshedForUlt" | "detonate zone client") => DuelArena,
            (
                Deadeye,
                "TeleporterUsed" | "MulticastRecallTeleport" | "MulticastOnAnchorDestroyed",
            )
            | (
                Stealth,
                "MulticastHandleTeleportStarted" | "Play Fake TP Feedback" | "HideForEnemies",
            )
            | (Wraith, "ClientCancelTeleport")
            | (
                Pine,
                "MulticastTeleportCompleted"
                | "Handle Travel"
                | "Multicast Event Usable Teleporter Spawned",
            )
            | (Terra, "Multicast_OnSuccessfulCast") => Teleport,
            (Pine | Wraith | Terra, "MulticastSucceedState" | "MulticastFailState")
                if matches!(
                    component,
                    Some(
                        "StartTeleportAndCheckDestination_TeleportExecute"
                            | "StartTeleportAndCheckDestination_TeleportStart"
                            | "DisappearAndEQS"
                            | "RewindMachine_FindTeleportLocationState"
                    )
                ) =>
            {
                Teleport
            }
            (Nox | Pine, "MulticastTransitionToState")
                if matches!(component, Some("Trap Component" | "TrapComp")) =>
            {
                OtherSignature
            }
            (Pandemic, "MulticastForceRespondToActorEvent")
                if component == Some("WaitForDisarm") =>
            {
                OtherSignature
            }
            (Sarge, "ActivateDropPod" | "OnActivateDropPod") => StimDropPod,
            (Sprinter, "Refill Magazine") => OverdriveRefill,
            (Sarge, "UpdatePosition") => OrbitalStrikeUpdate,
            (
                Vampire,
                "MulticastNotifySetLife"
                | "MulticastClearDamageOwner"
                | "MulticastSetNewDamageOwner",
            ) if component == Some("DamageSection_Vampire_Q_BloodArmor") => DismissOrDevour,
            (Sprinter | Terra | Wushu, "RemoteClientModuleEnd")
            | (Wushu, "Multicast Update Daggers" | "Multicast Fire Projectiles")
            | (Smonk, "MulticastKillOrAssist")
            | (
                Guide | Hunter | Gumshoe | Aggrobot | Cashew | Killjoy | Clay | Stealth
                | BountyHunter,
                "MulticastForceRespondToActorEvent",
            )
            | (Guide | Pandemic, "FuelEmpty" | "FuelFull")
            | (Deadeye, "OnWeaponFired")
            | (Vampire, "MulticastKill") => OtherSignature,
            // Other measured agent-actor calls include wall construction,
            // deploy and recall, detonations, tracking and projectile stops.
            (
                _,
                "ClientResetRemoteMovementPrediction"
                | "MulticastApplyLastSeenMinimapSnapshot"
                | "MulticastItemPickedUp"
                | "MulticastNotifyKilledEnemy"
                | "MulticastOnItemMovedToPersistentData"
                | "MulticastPlayContinuousEffectFromClient"
                | "Multi_StartHUDOnRoundStart"
                | "HandleRoundReset",
            ) => return None,
            _ if component.is_none() => OtherSignature,
            _ => return None,
        })
    }

    pub fn property(self, name: &str) -> Option<Kind> {
        Some(match (self.agent, name) {
            (_, "CursorWorldLocation") if self.tablet() => MapTargeting,
            (Rift, "IsPossessed") => MapTargeting,
            (Cashew, "EndingStrikeLocation") => ZoneWarning,
            (Guide, "Banking")
            | (Paprika, "ProjectileStopped" | "ProjectileThrown" | "Selected Point") => {
                ProjectileRedirect
            }
            (Cable, "Cocoon " | "Active Tether") => CocoonRescue,
            (Sequoia, "AssignedPlayspace") => DuelArena,
            (Terra, "RewindEndPointLocation" | "bIsRecording" | "bIsRewinding")
            | (Pine, "CurrentUsableTarget") => Teleport,
            (Hunter, "TrailPosition")
            | (Gumshoe | Cable | Hunter, "Target")
            | (
                Aggrobot,
                "Started Defusing" | "Started Planting" | "SeekingActive" | "Started Attack Windup",
            )
            | (Gumshoe, "Deployed" | "IsDeployed" | "Possessed")
            | (Breach, "ChargeDistance")
            | (Gumshoe | Guide | Hunter | Cashew, "IsPossessed") => OtherSignature,
            _ => return None,
        })
    }
}
