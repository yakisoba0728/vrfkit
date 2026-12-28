//! A property's group and slot, or the outer RPC and its declaring parameter
//! group. Inherited functions share a declaration across receiver classes.

use super::{Decoder, Scope};
use crate::groups::{
    BOMB_COMBAT_REPORT, BOMB_GAME_STATE, DOWNED_BASE, DOWNED_POINT, JANUS_CONTROLLER,
    OWNER_EXCLUSIVE_PLAYER_INFO, REPLAY_CONTROLLER, TEMPORARY_BASE, TEMPORARY_POINT,
};
use crate::wire::declarations;
use crate::{FieldDeclaration, FieldRecord, PacketSchema};

const EQUIP: &str = "/Game/Characters/States/Contexts/EquipRequestTransitionContext.EquipRequestTransitionContext_C";
const AUTO: &str = "/Script/ShooterGame.AutoEquipTransitionContext";
const TEAM: &str = "/Script/ShooterGame.BaseTeamState";
const TIMED: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";

pub(super) const SMOKES: [&str; 6] = [
    "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C",
    "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C",
    "/Game/Characters/Sarge/S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW.GameObject_Sarge_4_Smoke_ProductionNEW_C",
    "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke.GameObject_Smonk_NewSmoke_C",
    "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS.GameObject_Smonk_NewSmoke_PDS_C",
    "/Game/Characters/Wraith/S0/Ability_4/Zone_Wraith_4_Smoke.Zone_Wraith_4_Smoke_C",
];

impl Decoder<'_> {
    pub(super) fn context(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        field: FieldDeclaration<'_>,
        scope: Scope,
    ) -> bool {
        if let Some(receiver) = row
            .group_path
            .strip_suffix(vrf_schema::CLASS_NET_CACHE_SUFFIX)
        {
            let Some((function, crc)) = schema.field(&row.group_path, row.handle) else {
                return false;
            };
            let Some((class, name)) = field.group_path.rsplit_once(':') else {
                return false;
            };
            return scope == Scope::Main
                && name == function
                && receiver_matches(receiver, class, row)
                && self.parameter(field.compatible_checksum, field.handle, class, row)
                && rpc(
                    field.compatible_checksum,
                    field.handle,
                    field.group_path,
                    crc,
                    row.handle,
                );
        }
        match field.compatible_checksum {
            2280432031 | 3401222917 => {
                super::super::reflection::status_context(self.version, schema, row, field, scope)
            }
            2250887200 => {
                matches!(self.version, "13.10" | "13.11" | "china-13.11")
                    && scope == Scope::Main
                    && row.actor_net_guid != 0
                    && row.object_net_guid.is_none()
                    && field.handle == 15
                    && field.group_path == row.group_path.as_ref()
                    && SMOKES.contains(&field.group_path)
            }
            4096927958 => {
                matches!(
                    self.version,
                    "13.02"
                        | "13.04"
                        | "13.05"
                        | "13.06"
                        | "13.08"
                        | "13.09"
                        | "13.10"
                        | "13.11"
                        | "china-13.11"
                ) && row.actor_net_guid != 0
                    && row
                        .object_net_guid
                        .is_some_and(|n| n != 0 && n != row.actor_net_guid)
                    && field.handle == 3
                    && field.group_path == row.group_path.as_ref()
                    && field.group_path == "/Script/ShooterGame.ExternalResourceComponent"
            }
            _ => self.property(field),
        }
    }

    fn property(self, field: FieldDeclaration<'_>) -> bool {
        let h = field.handle;
        let early = self.version == "11.06";
        let team_slot = if matches!(self.version, "12.10" | "12.11") {
            3
        } else {
            2
        };
        let group = vrf_decode::canonical_group(field.group_path);
        let crc = field.compatible_checksum;
        match (crc, group) {
            (
                4213044345,
                "/Script/ShooterGame.AnimatedZoomComponent"
                | "/Script/ShooterGame.ZoomMultiplierComponent",
            ) => h == 9,
            (965928656, "/Script/ShooterGame.BombTeamComponent")
            | (620092719, "/Script/ShooterGame.TeamRoleComponent") => h == team_slot,
            (3396208747, TEAM) => h == 19,
            (17080206, TEAM) => h == 18,
            (1595458491, EQUIP) | (107481604, AUTO) => h == if early { 1 } else { 2 },
            (1595458491, "/Script/ShooterGame.SlotModifierComponent") => h == 2,
            (43859490, "/Script/ShooterGame.FiniteSpeedMovementComponent") => h == 3,
            (
                299573704,
                "/Game/Voting/DrawVote/Vote_Draw_Round1.Vote_Draw_Round1_C"
                | "/Game/Voting/DrawVote/Vote_Draw_Round2.Vote_Draw_Round2_C"
                | "/Game/Voting/DrawVote/Vote_Draw_Round3.Vote_Draw_Round3_C"
                | "/Game/Voting/Remake/RemakeVoteNew.RemakeVoteNew_C"
                | "/Game/Voting/Surrender/SurrenderVote.SurrenderVote_C"
                | "/Game/Voting/TimeoutVote.TimeoutVote_C",
            ) => h == 15,
            (2657460252, "/Script/ShooterGame.ReadyingStateComponent") => h == 4,
            (2716306929, BOMB_GAME_STATE) => matches!(
                (self.version, h),
                ("13.05" | "13.06", 110)
                    | ("13.08", 91)
                    | ("13.09" | "13.10" | "13.11" | "china-13.11", 98)
            ),
            (419838340, "/Script/ShooterGame.TrapComponent") => h == 2,
            (3720275287, EQUIP) | (678560378, AUTO) => h == u32::from(!early),
            (1264531017, "/Script/ShooterGame.SplineMovementComponent") => h == 6,
            (3603434984, "/Script/ShooterGame.DownedComponent") => h == 2,
            (3610393292, "/Game/Blueprint/SoundBarrier.SoundBarrier_C") => h == 15,
            (324659959, "/Script/ShooterGame.GunRequestComponent") => h == 3,
            (1899373293, BOMB_GAME_STATE) => {
                matches!((self.version, h), ("13.02", 73) | ("13.04" | "13.05", 74))
            }
            // Actor role slots are shared by native and Blueprint classes.
            (4109980037 | 1710918439, _) => h == if crc == 4109980037 { 3 } else { 12 },
            (3151779304, "/Script/ShooterGame.ReadyingStateComponent") => h == 2,
            (985368745, "/Script/ShooterGame.InteractableUserComponent") => h == 3,
            (2048697847, "/Script/ShooterGame.PurchasedItemComponent") => h == 5,
            (377304267, BOMB_GAME_STATE) => h == self.phase_slot() + if early { 24 } else { 25 },
            (959494593, BOMB_GAME_STATE) => h == self.phase_slot(),
            (1734112453, TIMED) => h == 18,
            (1767712565, TIMED) => h == 16,
            (1086860633, BOMB_GAME_STATE) => h == if self.rounds.parent() == 81 { 52 } else { 51 },
            (3363157907, BOMB_COMBAT_REPORT) => h == 2,
            (1349268968, "/Game/GameModes/Common/BaseJanusPlayerState.BaseJanusPlayerState_C") => {
                match self.rounds.parent() {
                    88 | 89 => h == 26,
                    _ => self.version == "12.06" && h == 29,
                }
            }
            (
                1349268968,
                "/Game/GameModes/Common/BaseReplayPlayerState.BaseReplayPlayerState_C"
                | "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C",
            ) => h == 29,
            (1349268968, OWNER_EXCLUSIVE_PLAYER_INFO) => {
                h == declarations::reward_slot(self.version) + 29
            }
            (1493759848, "/Script/ShooterGame.PlayerMatchStatsComponent")
            | (1374206702, "/Script/ShooterGame.AbilityTuningComponent")
            | (
                576266545,
                "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C",
            )
            | (3301618856, "/Script/ShooterGame.EffectManagerComponent") => h == 2,
            (976048801, OWNER_EXCLUSIVE_PLAYER_INFO) => {
                h == declarations::reward_slot(self.version)
            }
            (1690573007, BOMB_GAME_STATE) => h == self.rounds.parent(),
            (3860219720, BOMB_GAME_STATE) => match self.rounds.parent() {
                88 | 89 => h == 57,
                92 | 95 => h == 60,
                _ => false,
            },
            _ => false,
        }
    }

    fn phase_slot(self) -> u32 {
        match self.version {
            "13.05" | "13.06" => 115,
            "13.08" => 96,
            _ if self.rounds.expanded() => 103,
            _ => self.rounds.parent() + 30,
        }
    }

    fn parameter(self, crc: u32, slot: u32, class: &str, row: &FieldRecord) -> bool {
        use vrf_decode::damage_assists::Route;
        if matches!(
            crc,
            1114084337 | 603356211 | 1857516780 | 4009348978 | 785905880
        ) {
            let Some(damage) = self.damage else {
                return false;
            };
            let expected = match crc {
                1114084337 | 603356211 => damage.parent(Route::Point) - 14,
                1857516780 | 4009348978 => damage.parent(Route::Point) - 16,
                _ if row.handle == 0 => damage.parent(Route::Base),
                _ => damage.parent(Route::Point),
            };
            return slot == u32::from(expected);
        }
        match class {
            "/Script/ShooterGame.ShooterGameState" if crc == 3954716686 => {
                row.handle
                    == match self.version {
                        "11.06" | "11.07" | "11.08" | "11.09" => 23,
                        _ => 25,
                    }
            }
            "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C" => {
                crc == declarations::voice::Layout::new(self.version).priority_crc()
            }
            "/Script/ShooterGame.AresPlayerController" => {
                row.handle
                    == u32::from(crc == 3848100358)
                        + match self.version {
                            "11.06" | "11.07" | "11.08" | "11.09" | "11.10" => 19,
                            "13.11" | "china-13.11" => 21,
                            _ => 20,
                        }
            }
            _ => true,
        }
    }
}

fn receiver_matches(receiver: &str, class: &str, row: &FieldRecord) -> bool {
    match class {
        "/Script/ShooterGame.ShooterGameState" => {
            vrf_decode::canonical_group(receiver) == BOMB_GAME_STATE
        }
        "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C" => receiver == TIMED,
        "/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C" => {
            declarations::notifications::character_slot(&row.group_path) == Some(row.handle)
        }
        "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C" => {
            declarations::voice::receiver(&row.group_path)
        }
        "/Script/ShooterGame.AresEquippable" => {
            declarations::gun(receiver)
                || (row.handle == 2
                    && matches!(
                        receiver,
                        "/Game/Characters/Deadeye/S0/Ability_Q/Gun/Gun_Deadeye_Q_Pistol.Gun_Deadeye_Q_Pistol_C"
                            | "/Game/Characters/Deadeye/S0/Ability_X/Gun_Giantslayer/Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype.Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C"
                            | "/Game/Characters/Sprinter/S0/Ability_X/Gun_Sprinter_X_HeavyLightningGun_Production.Gun_Sprinter_X_HeavyLightningGun_Production_C"
                    ))
        }
        "/Script/ShooterGame.CellularPatch" => matches!(
            (receiver, row.handle),
            (
                "/Game/Characters/Pandemic/S0/Ability_X/Patch_Pandemic_X_Circular.Patch_Pandemic_X_Circular_C",
                1
            ) | (
                "/Game/Characters/Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production.Patch_Thorne_4_SlowField_Production_C",
                3
            )
        ),
        "/Script/ShooterGame.AresPlayerController" => {
            matches!(receiver, JANUS_CONTROLLER | REPLAY_CONTROLLER)
        }
        _ => receiver == class,
    }
}

#[rustfmt::skip]
fn rpc(crc: u32, slot: u32, path: &str, function: u32, handle: u32) -> bool {
    matches!((crc, slot, path, function, handle),
        (2146801015, 1, "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToAll", 1677810941, 1) |
        (3577416193, 1, "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToAll", 1677810941, 1) |
        (2146801015, 1, "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam", 2373596187, 2) |
        (3577416193, 1, "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam", 2373596187, 2) |
        (2753932650, 0, "/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C:UpdateHalosEvent", 30883245, 0 | 1) |
        (3954716686, 0, "/Game/Environment/Plummet/Blueprints/RespawningPlummetShootable.RespawningPlummetShootable_C:OnPhaseChangeEvent", 314737066, 1) |
        (1266963872, 0, "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep", 3522596993, 1) |
        (2721616182, 0, "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombExplodedRPC", 945187375, 7) |
        (2721616182, 0, "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombPlantCancelRPC", 2895353423, 9) |
        (2721616182, 1, "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombPlantStartRPC", 4239199107, 12) |
        (2721616182, 2, "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombPlantedRPC", 3683940085, 10) |
        (3954716686, 0, "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C:OnPhaseChangeEvent", 314737066, 0) |
        (330103867, 0, "/Game/Interactable/WindowShield.WindowShield_C:PlayDoorSounds", 992499355, 3) |
        (1474932876, 1, "/Game/Interactable/WindowShield.WindowShield_C:PlayDoorSounds", 992499355, 3) |
        (3282858577, 1, "/Game/Interactable/WindowShield.WindowShield_C:UpdateNavLinks", 492391491, 4) |
        (3444119641, 0, "/Game/Interactable/WindowShield.WindowShield_C:UpdateNavLinks", 492391491, 4) |
        (2270825073, 33, "/Script/ShooterGame.AresEquippable:MulticastPlayContinuousEffectFromClient", 77334205, 1 | 2) |
        (2270825073, 29, "/Script/ShooterGame.AresEquippable:MulticastPlayOneShotEffectFromClient", 950962392, 2 | 3) |
        (3954716686, 0, "/Script/ShooterGame.AresPlayerController:ClientGamePhaseBegin", 2539044092, 19..=21) |
        (3848100358, 0, "/Script/ShooterGame.AresPlayerController:ClientGamePhaseEnded", 506138309, 20..=22) |
        (303536822, 7, "/Script/ShooterGame.CellularPatch:NetMulticastUpdateNodeGrid", 29324730, 1 | 3) |
        (785905880, 25..=27, "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Base", 3601293819, 0) |
        (1857516780, 17..=19, "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Base", 3601293819, 0) |
        (785905880, 33..=35, "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Point", 457657198, 1) |
        (4009348978, 17..=19, "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Point", 457657198, 1) |
        (2270825073, 32, "/Script/ShooterGame.EffectManagerComponent:MulticastPlayContinuousEffect", 2600637629, 0) |
        (2270825073, 28, "/Script/ShooterGame.EffectManagerComponent:MulticastPlayOneShotEffect", 1392462116, 1) |
        (2591136279, 5, "/Script/ShooterGame.EffectManagerComponent:MulticastStopContinuousEffect", 3464519559, 2) |
        (2270825073, 28, "/Script/ShooterGame.EffectManagerComponent:ReplayRecordContinuousEffect", 3340554878, 4) |
        (2270825073, 27, "/Script/ShooterGame.EffectManagerComponent:ReplayRecordOneShotEffect", 2998222739, 5) |
        (3263282135, 1, "/Script/ShooterGame.ForceModuleManagerComponent:NetMulticastApplyForceModule", 2950689375, 1) |
        (3644336026, 0, "/Script/ShooterGame.ForceModuleManagerComponent:NetMulticastEnforceEndOfLifeCleanup", 2899835460, 2) |
        (3263282135, 1, "/Script/ShooterGame.ForceModuleManagerComponent:NetMulticastRemoveForceModule", 482270440, 3) |
        (2305320373, 1, "/Script/ShooterGame.GunRequestComponent:NetMulticastCancelGunRequest", 4271824674, 0) |
        (2305320373, 1, "/Script/ShooterGame.GunRequestComponent:NetMulticastFulfillGunRequest", 1564672233, 1) |
        (2305320373, 1, "/Script/ShooterGame.GunRequestComponent:NetMulticastMakeGunRequest", 1542813171, 2) |
        (1114084337, 20, DOWNED_BASE, 1184978359, 0) |
        (603356211, 20 | 21, DOWNED_POINT, 2458579694, 1) |
        (2270825073, 28, "/Script/ShooterGame.ReplayEffectComponent:ReplayPlayContinuousEffectAtLocation", 351127592, 0) |
        (2270825073, 24, "/Script/ShooterGame.ReplayEffectComponent:ReplayPlayOneShotEffectAtLocation", 4190414042, 1) |
        (3239582843, 1, "/Script/ShooterGame.ShooterGameState:MulticastEndRound", 838897005, 14) |
        (1114084337, 19..=21, TEMPORARY_BASE, 3867273617, 21) |
        (603356211, 19..=21, TEMPORARY_POINT, 2563080754, 22) |
        (3954716686, 0, "/Script/ShooterGame.ShooterGameState:MulticastSetPhase", 1520891497, 23 | 25) |
        (1194457553, 0, "/Script/ShooterGame.TrapComponent:MulticastTransitionToState", 1108685700, 0)
    )
}
