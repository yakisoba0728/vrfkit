"""Measured actor, component, handle and build combinations for empty calls.

ClassNetCache bounds are declared slot counts. Zero parameters cannot
distinguish signatures. Check the opening actor and stream evidence in
state_rpc_evidence before reporting one of these aliases.
"""
from __future__ import annotations

from dataclasses import dataclass

from wire_bits import WireError


@dataclass(frozen=True)
class Command:
    path: str
    slots: int
    handle: int
    name: str
    checksum: int


@dataclass(frozen=True)
class Binding:
    command: Command
    actor: str
    builds: frozenset[str]


def _asset(asset):
    return "/Game/Characters/" + asset + "." + asset.rsplit("/", 1)[1] + "_C"


def _bind(command, actor, builds):
    return Binding(command, actor, frozenset(builds.split()))


SCRIPT = "/Script/ShooterGame."
BEND = _asset("States/ProjectileBending_StateComponent")
COSMETIC = "Comp_Projectile_CosmeticPlayEffectUntilTrigger"
BEND_STOP = Command(BEND, 2, 0, "Event OnStopEvent", 2446681767)
BEND_FORCE = Command(BEND, 2, 1, "MulticastForceRespondToActorEvent", 1420153908)
RESPOND = Command(SCRIPT + "RespondToEventStateComponent", 1, 0,
                  "MulticastForceRespondToActorEvent", 1420153908)
TIMED = Command(SCRIPT + "TimedStateComponent", 3, 2, "MulticastForceRespondToActorEvent", 1420153908)
EQS_FAIL = Command(SCRIPT + "EQSStateComponent", 5, 0, "MulticastFailState", 2032300828)
EQS_OK = Command(SCRIPT + "EQSStateComponent", 5, 1, "MulticastSucceedState", 2088781761)
MODULE = Command(SCRIPT + "ApplyForceModuleStateComponent", 4, 0, "RemoteClientModuleEnd", 135945335)
PREVENT = Command(_asset("States/PreventDeath_StateComponent"), 4, 0, "Multicast Death Prevented", 2190833595)
RESET = Command(SCRIPT + "EquippableStateMachineComponent", 1, 0, "ClientResetStateMachine", 248682106)
TRIGGER = Command(_asset("Global/Projectiles/Cosmetics/" + COSMETIC), 1, 0, "Multicast Event Triggered", 295469988)
COUNTDOWN = Command("/Game/GameModes/HURM/OrbSpawners/CountdownState.CountdownState_C",
                    1, 0, "OnPreviewTimeStarted", 386920475)
COVER = Command(_asset("Sequoia/S0/Ability_X/GameObject_Sequoia_X_ArenaCover"),
                1, 0, "MulticastBeginIntroSequence", 3070223943)

MARKER = COSMETIC + "Marker"
LOOP = COSMETIC + "SoundLoop"
PRE = "Comp_Projectile_PreRedirectCosmeticTrail"
POST = "Comp_Projectile_PostRedirectCosmeticTrail"
COVERS = (
    "Cover1_GEN_VARIABLE.ChildActor_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
    "Cover2_GEN_VARIABLE.Cover2_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
    "Cover3_GEN_VARIABLE.Cover3_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
)

BOT = _asset("Killjoy/S0/Ability_Q/Ability_Killjoy_Q_Alarmbot")
DOUBLE = _asset("Terra/S0/Ability_Q/Ability_Terra_Q_DoubleDash")
GLOBAL = _asset("Wraith/S0/Ability_X/Ability_Wraith_X_GlobalTeleport")
MAGE = _asset("Mage/S0/Ability_Q/Ability_Mage_Q_Wall")
PINE = _asset("Pine/S0/Ability_4/Ability_Pine_4_UsableTP")
REWIND = _asset("Terra/S0/Ability_E/Ability_Terra_E_RewindTime")
SELF_RES = _asset("Phoenix/S0/Ability_X/Production/Ability_Phoenix_X_SelfRes_Production")
SHORT = _asset("Wraith/S0/Ability_E/Ability_Wraith_E_ShortTeleport")
SMOKE = _asset("Wushu/S0/Ability_4/Ability_Wushu_4_Smoke")
TURRET = _asset("Killjoy/S0/Ability_E/Ability_Killjoy_E_Turret")
WAVE = _asset("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk")

PAPRIKA = "13.09 13.10 13.11 china-13.11"
TERRA = "11.07 11.09 12.01 12.02 12.04 12.09 13.01"
MAGE_BUILDS = "12.00 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"
SHORT_BUILDS = ("11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.04 12.05 12.07 13.01 13.02 13.04 "
                "13.05 13.06 13.08 13.10 13.11 china-13.11")
PINE_BUILDS = "11.07 11.11 12.03 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"
COVER_BUILDS = "11.06 11.08 12.00 12.01 12.03 12.07 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11"

PROFILES = {
    "AirBendingState": (
        _bind(BEND_STOP, _asset("Paprika/S0/Ability_X/Ability_Paprika_X_FullBendPop"), PAPRIKA),
        _bind(BEND_STOP, SMOKE,
              "11.06 11.09 11.10 11.11 12.03 12.04 12.05 12.06 12.07 12.08 12.09 13.01 13.02 13.04 13.05 "
              "13.06 13.08 13.10 13.11"),
        _bind(BEND_FORCE, SMOKE, "13.01 13.02 13.11"),
    ),
    "BendingState": (
        _bind(BEND_STOP, MAGE, "13.05"),
        _bind(BEND_STOP, _asset("Phoenix/S0/Ability_Q/Production/Ability_Phoenix_Q_FireballWall_Production"),
              "11.07 11.08 11.09 11.10 11.11 12.00 12.02 12.03 12.04 12.08 12.09 13.01 13.02 13.04 13.05 "
              "13.06 13.08 13.10 13.11 china-13.11"),
        _bind(BEND_FORCE, MAGE, MAGE_BUILDS),
    ),
    MARKER: (
        _bind(TRIGGER, _asset("BountyHunter/S0/Ability_E/Projectile_E_BountyHunter_Divebomb"),
              "12.04 13.01 13.02 13.04 13.05 13.06 13.10"),
        _bind(TRIGGER, _asset("BountyHunter/S0/Ability_Q/Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion"),
              "11.09 11.10 12.00 12.03 12.04 12.05 12.06 12.07 12.08 13.01 13.02 13.04 13.05 13.06 13.09 "
              "13.10 13.11 china-13.11"),
        _bind(TRIGGER, _asset("Paprika/S0/Ability_X/Projectile_Paprika_X_FullBendPop"), PAPRIKA),
    ),
    LOOP: (
        _bind(TRIGGER, _asset("Pine/S0/Ability_Q/Projectile_Pine_Q_TrapGrenade"), PINE_BUILDS),
        _bind(TRIGGER, _asset("Pine/S0/Ability_Q/Projectile_Pine_Q_TrapGrenadeUnderhand"),
              "11.11 12.03 13.01 13.02 13.04 13.05 13.10 13.11"),
    ),
    "DashStateMachine": (
        _bind(RESET, _asset("Wushu/S0/Ability_E/Ability_Wushu_E_Dash_Production"),
              "11.06 11.07 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.06 12.07 12.08"),
    ),
    "DisappearAndEQS": (
        _bind(EQS_FAIL, GLOBAL, "13.05"),
        _bind(EQS_OK, GLOBAL,
              "11.06 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.04 12.05 12.07 13.01 13.02 13.04 13.05 "
              "13.06 13.08 13.10 13.11 china-13.11"),
    ),
    "DoubleDash_First_ForceModuleState": (_bind(MODULE, DOUBLE, TERRA),),
    "DoubleDash_First_StopMovementForceModuleState": (_bind(MODULE, DOUBLE, TERRA),),
    "DoubleDash_Second_ForceModuleState": (_bind(MODULE, DOUBLE, TERRA),),
    "FastIntroState": (_bind(COUNTDOWN, WAVE, "13.01 13.05 13.11"),),
    "FastOutroState": (_bind(COUNTDOWN, WAVE, "13.01 13.05 13.11"),),
    "IntroFadeoutState": (_bind(COUNTDOWN, WAVE, "13.01 13.02 13.05 13.11"),),
    "PreSlowIntroState": (_bind(COUNTDOWN, WAVE, MAGE_BUILDS),),
    "PreventDeathState": (
        _bind(PREVENT, SELF_RES,
              "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.08 12.09 13.01 13.02 "
              "13.04 13.05 13.06 13.08 13.10 13.11 china-13.11"),
    ),
    "ReclaimStateMachine": (
        _bind(RESET, TURRET, "11.06 11.08 11.09 11.10 12.00 12.08 12.09"),
        _bind(RESET, BOT, "11.06 11.08 11.09 11.10 12.00 12.08 12.09"),
    ),
    "Reclaim_ChannelReclaimState": (
        _bind(TIMED, TURRET, "13.01 13.05"),
        _bind(TIMED, BOT, "13.01"),
    ),
    "Reclaim_WaitForReclaimStartState": (
        _bind(RESPOND, TURRET, "11.06 11.08 11.09 12.00 12.08 12.09 13.01 13.02 13.04 13.05 13.10 13.11"),
        _bind(RESPOND, BOT,
              "11.06 11.08 11.09 11.10 12.00 12.08 12.09 13.01 13.02 13.04 13.05 13.10 13.11"),
    ),
    "RewindMachine_ApplyForceModuleState": (_bind(MODULE, REWIND, TERRA),),
    "RewindMachine_FindTeleportLocationState": (
        _bind(EQS_OK, REWIND,
              "11.07 11.09 12.01 12.02 12.04 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11 china-13.11"),
    ),
    "SelfResFindTeleportLocationState": (
        _bind(EQS_OK, SELF_RES,
              "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.08 12.09 13.01 13.02 "
              "13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11"),
    ),
    "SingleDash_ForceModuleState": (_bind(MODULE, DOUBLE, "13.01"),),
    "Slide_State_Sliding": (
        _bind(MODULE, _asset("Sprinter/S0/Ability_E/Ability_Sprinter_E_Sprint_Production"),
              "11.06 11.07 12.01 12.02 12.03 12.05 12.06 12.07 13.01"),
    ),
    "SlowIntroState": (_bind(COUNTDOWN, WAVE, MAGE_BUILDS),),
    "SlowOutroState": (_bind(COUNTDOWN, WAVE, MAGE_BUILDS),),
    "SlowRoundStateMachine": (
        _bind(RESET, _asset("Deadeye/S0/Ability_Q/Gun/Gun_Deadeye_Q_Pistol"),
              "11.06 11.07 11.08 11.09 11.10 12.00 12.01 12.02 12.03 12.04 12.05 12.06 12.07"),
    ),
    "StartTeleportAndCheckDestination_TeleportExecute": (
        _bind(EQS_FAIL, SHORT, "13.05"),
        _bind(EQS_OK, PINE, PINE_BUILDS),
        _bind(EQS_OK, SHORT, SHORT_BUILDS),
    ),
    "StartTeleportAndCheckDestination_TeleportStart": (
        _bind(EQS_OK, PINE, PINE_BUILDS),
        _bind(EQS_OK, SHORT, SHORT_BUILDS),
    ),
    "State_Dashing": (
        _bind(MODULE, _asset("Wushu/S0/Ability_E/Ability_Wushu_E_Dash"),
              "12.09 13.01"),
    ),
    "WaitForDisarm": (
        _bind(RESPOND, _asset("Pandemic/S0/Ability_X/Ability_Pandemic_X_SmokeSite_New"),
              "13.01 13.02 13.04 13.05 china-13.11"),
    ),
    "WaitForPossessedDeath": (
        _bind(RESPOND, _asset("Cashew/S0/Ability_4/Ability_Cashew_4_Spider_LockOn"),
              "12.05 12.08 13.01 13.02 13.04 13.05 13.10 13.11"),
        _bind(RESPOND, _asset("Guide/S0/Ability_Q/Ability_Guide_Q_PossessableScout"),
              "11.06 11.07 11.08 11.09 11.11 12.01 12.02 12.05 12.06 12.08 13.01 13.02 13.04 13.05 13.06 "
              "13.09 13.10 13.11"),
    ),
    "WaitForReactivate": (
        _bind(RESPOND, _asset("Stealth/S0/Ability_E/Ability_Stealth_E_Teleport"),
              "11.06 11.07 12.00 12.02 12.03 12.04 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11 "
              "china-13.11"),
    ),
    "WaitForReactivateState": (
        _bind(RESPOND, _asset("Clay/S0/Ability_Q/Ability_Clay_Q_Satchel"),
              "11.06 11.07 11.08 11.09 12.00 12.08 12.09 13.01 13.02 13.04 13.05 13.10"),
    ),
    "WallLingerState": (
        _bind(COUNTDOWN, WAVE, "13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"),
    ),
}
TRAIL = (
    _bind(TRIGGER, _asset("Paprika/S0/Ability_E/Projectile_Paprika_E_RedirectPull"), PAPRIKA),
    _bind(TRIGGER, _asset("Paprika/S0/Ability_E/Projectile_Paprika_E_RedirectPull_Underhand"),
          "13.10 13.11 china-13.11"),
    _bind(TRIGGER, _asset("Paprika/S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash"), PAPRIKA),
    _bind(TRIGGER, _asset("Paprika/S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash_Underhand"), PAPRIKA),
)

PROFILES[PRE] = PROFILES[POST] = TRAIL
PROFILES.update({leaf: (_bind(COVER, leaf, COVER_BUILDS),) for leaf in COVERS})


def signatures(leaf, build):
    """Fix the candidate layout before inspecting any payload bits."""
    selected = [entry.command for entry in PROFILES[leaf] if build in entry.builds]
    if not selected:
        raise WireError("unvalidated_build")
    return selected


def require_actor(leaf, build, actor_class, handle):
    for profile in PROFILES[leaf]:
        if (profile.actor == actor_class and build in profile.builds
                and profile.command.handle == handle):
            return profile.command
    raise WireError("state_actor_signature")
