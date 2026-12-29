//! Allowed inherited receivers are narrower than the parameter's C++ class.
//! The outer method slot and the physical parameter slot are checked separately.

use super::{BOMB, BuildId, DeclarationKey, Group, MAGE, TIMED, canonical_group};

const GAME: &str = "/Script/ShooterGame.ShooterGameState";
const BOMB_BASE: &str = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C";
const BODY: &str = "/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C";
const VOICE: &str = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C";
const GEAR: &str = "/Script/ShooterGame.AresEquippable";
const PATCH: &str = "/Script/ShooterGame.CellularPatch";
const CONTROLLER: &str = "/Script/ShooterGame.AresPlayerController";
const DOWN: &str = "/Script/ShooterGame.LifeStateEventsComponent";
const DAMAGE: &str = "/Script/ShooterGame.DamageableComponent";
const EFFECT: &str = "/Script/ShooterGame.EffectManagerComponent";
const REPLAY: &str = "/Script/ShooterGame.ReplayEffectComponent";
const FORCE: &str = "/Script/ShooterGame.ForceModuleManagerComponent";
const GUN_REQUEST: &str = "/Script/ShooterGame.GunRequestComponent";
const BOMB_EVENTS: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C";
const WINDOW: &str = "/Game/Interactable/WindowShield.WindowShield_C";

fn inherits(outer: DeclarationKey<'_>, class: &str) -> bool {
    let Some(receiver) = outer.group().strip_suffix("_ClassNetCache") else {
        return false;
    };
    let slot = outer.handle();
    match class {
        GAME => canonical_group(receiver) == BOMB,
        BOMB_BASE => receiver == TIMED,
        BODY => match slot {
            0 => Group::CharacterExceptMage.matches(outer.group()),
            1 => outer.group() == MAGE,
            _ => false,
        },
        VOICE => Group::Voice.matches(outer.group()),
        GEAR => {
            Group::Gun.matches(receiver)
                || (slot == 2
                    && matches!(
                        receiver,
                        "/Game/Characters/Deadeye/S0/Ability_Q/Gun/Gun_Deadeye_Q_Pistol.Gun_Deadeye_Q_Pistol_C"
                            | "/Game/Characters/Deadeye/S0/Ability_X/Gun_Giantslayer/Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype.Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C"
                            | "/Game/Characters/Sprinter/S0/Ability_X/Gun_Sprinter_X_HeavyLightningGun_Production.Gun_Sprinter_X_HeavyLightningGun_Production_C"
                    ))
        }
        PATCH => matches!(
            (receiver, slot),
            (
                "/Game/Characters/Pandemic/S0/Ability_X/Patch_Pandemic_X_Circular.Patch_Pandemic_X_Circular_C",
                1
            ) | (
                "/Game/Characters/Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production.Patch_Thorne_4_SlowField_Production_C",
                3
            )
        ),
        CONTROLLER => matches!(
            receiver,
            "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C"
                | "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C"
        ),
        _ => receiver == class,
    }
}

pub(super) fn matches(build: BuildId, outer: DeclarationKey<'_>, arg: DeclarationKey<'_>) -> bool {
    let Some((class, method)) = arg.group().rsplit_once(':') else {
        return false;
    };
    if method != outer.name() || !inherits(outer, class) {
        return false;
    }
    let v = build.version();
    let field = (arg.crc(), arg.handle());
    let controller = match v {
        v if v <= "11.10" => 19,
        "13.11" | "china-13.11" => 21,
        _ => 20,
    };
    match (class, method, outer.crc(), outer.handle()) {
        (VOICE, "TriggerVOLineToAll", 1677810941, 1)
        | (VOICE, "TriggerVOLineToTeam", 2373596187, 2) => field == (build.voice_priority_crc(), 1),
        (BODY, "UpdateHalosEvent", 30883245, 0 | 1) => field == (2753932650, 0),
        (BOMB_BASE, "MulticastBeep", 3522596993, 1) => field == (1266963872, 0),
        (BOMB_EVENTS, "BombExplodedRPC", 945187375, 7)
        | (BOMB_EVENTS, "BombPlantCancelRPC", 2895353423, 9) => field == (2721616182, 0),
        (BOMB_EVENTS, "BombPlantStartRPC", 4239199107, 12) => field == (2721616182, 1),
        (BOMB_EVENTS, "BombPlantedRPC", 3683940085, 10) => field == (2721616182, 2),

        (
            "/Game/Environment/Plummet/Blueprints/RespawningPlummetShootable.RespawningPlummetShootable_C",
            "OnPhaseChangeEvent",
            314737066,
            1,
        )
        | (
            "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C",
            "OnPhaseChangeEvent",
            314737066,
            0,
        ) => field == (3954716686, 0),
        (WINDOW, "PlayDoorSounds", 992499355, 3) => {
            matches!(field, (330103867, 0) | (1474932876, 1))
        }
        (WINDOW, "UpdateNavLinks", 492391491, 4) => {
            matches!(field, (3444119641, 0) | (3282858577, 1))
        }
        (CONTROLLER, "ClientGamePhaseBegin", 2539044092, h) => {
            h == controller && field == (3954716686, 0)
        }
        (CONTROLLER, "ClientGamePhaseEnded", 506138309, h) => {
            h == controller + 1 && field == (3848100358, 0)
        }
        (GAME, "MulticastSetPhase", 1520891497, h) => {
            h == (if v <= "11.09" { 23 } else { 25 }) && field == (3954716686, 0)
        }
        (GAME, "MulticastEndRound", 838897005, 14) => field == (3239582843, 1),

        (GEAR, "MulticastPlayContinuousEffectFromClient", 77334205, 1 | 2) => {
            field == (2270825073, 33)
        }
        (GEAR, "MulticastPlayOneShotEffectFromClient", 950962392, 2 | 3) => {
            field == (2270825073, 29)
        }
        (EFFECT, "MulticastPlayContinuousEffect", 2600637629, 0) => field == (2270825073, 32),
        (EFFECT, "MulticastPlayOneShotEffect", 1392462116, 1)
        | (EFFECT, "ReplayRecordContinuousEffect", 3340554878, 4)
        | (REPLAY, "ReplayPlayContinuousEffectAtLocation", 351127592, 0) => {
            field == (2270825073, 28)
        }
        (EFFECT, "ReplayRecordOneShotEffect", 2998222739, 5) => field == (2270825073, 27),
        (REPLAY, "ReplayPlayOneShotEffectAtLocation", 4190414042, 1) => field == (2270825073, 24),
        (EFFECT, "MulticastStopContinuousEffect", 3464519559, 2) => field == (2591136279, 5),

        (PATCH, "NetMulticastUpdateNodeGrid", 29324730, 1 | 3) => field == (303536822, 7),
        (FORCE, "NetMulticastApplyForceModule", 2950689375, 1)
        | (FORCE, "NetMulticastRemoveForceModule", 482270440, 3) => field == (3263282135, 1),
        (FORCE, "NetMulticastEnforceEndOfLifeCleanup", 2899835460, 2) => field == (3644336026, 0),
        (GUN_REQUEST, "NetMulticastCancelGunRequest", 4271824674, 0)
        | (GUN_REQUEST, "NetMulticastFulfillGunRequest", 1564672233, 1)
        | (GUN_REQUEST, "NetMulticastMakeGunRequest", 1542813171, 2) => field == (2305320373, 1),
        ("/Script/ShooterGame.TrapComponent", "MulticastTransitionToState", 1108685700, 0) => {
            field == (1194457553, 0)
        }

        (DAMAGE, "MulticastNotifyDamage_Base", 3601293819, 0) => build
            .damage_assists()
            .is_some_and(|d| field == (785905880, d.base) || field == (1857516780, d.point - 16)),
        (DAMAGE, "MulticastNotifyDamage_Point", 457657198, 1) => build
            .damage_assists()
            .is_some_and(|d| field == (785905880, d.point) || field == (4009348978, d.point - 16)),
        (GAME, "MulticastReceivePlayerTemporaryDeathEvent_Base", 3867273617, 21) => build
            .damage_assists()
            .is_some_and(|d| field == (1114084337, d.point - 14)),
        (GAME, "MulticastReceivePlayerTemporaryDeathEvent_Point", 2563080754, 22) => build
            .damage_assists()
            .is_some_and(|d| field == (603356211, d.point - 14)),
        (DOWN, "MulticastReceivePlayerDownedEvent_Base", 1184978359, 0) => {
            field == (1114084337, 20) && build.damage_assists().is_some_and(|d| d.point == 34)
        }
        (DOWN, "MulticastReceivePlayerDownedEvent_Point", 2458579694, 1) => build
            .damage_assists()
            .is_some_and(|d| d.point >= 34 && field == (603356211, d.point - 14)),
        _ => false,
    }
}
