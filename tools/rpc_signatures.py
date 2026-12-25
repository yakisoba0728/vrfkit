"""Measured main-stream ClassNetCache declarations for unresolved RPCs.

These tables are local to the opt-in reader. A matching bare instance name
only selects a candidate. The selected function and every transmitted member
must also exist in this replay's declarations. See docs/RECOVERED_RPCS.md.
"""
from __future__ import annotations

from dataclasses import dataclass
from functools import cached_property, lru_cache
import re
from types import MappingProxyType

import state_rpc_signatures as state
from wire_bits import WireError

UNRESOLVED = "__vrfkit_unresolved_class_net_cache_payload__"
SHOOTER = "/Script/ShooterGame."
STATES = "/Game/Characters/States/"
CNC = "_ClassNetCache"
PREFIX = "++Ares-Core+release-"
BUILDS = frozenset((
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01",
    "12.02", "12.03", "12.04", "12.05", "12.06", "12.07", "12.08", "12.09",
    "12.10", "12.11", "13.00", "13.01", "13.02", "13.04", "13.05", "13.06",
    "13.08", "13.09", "13.10", "13.11", "china-13.11",
))


def _state(name):
    return f"{STATES}{name}.{name}_C"


ARMOR = "AttachedDamageSection"
BLOOD = "DamageSection_Vampire_Q_BloodArmor"
PREVENT = "PreventDeathDamageSection"
HEALTH = "HealthDamageSection"
DAMAGE_CLASSES = {
    ARMOR: "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C",
    BLOOD: ("/Game/Characters/Vampire/S0/Ability_Q/DamageSection_Vampire_Q_Heal_BloodArmor."
            "DamageSection_Vampire_Q_Heal_BloodArmor_C"),
    PREVENT: SHOOTER + "AttachedDamageSectionComponent",
    HEALTH: SHOOTER + "ChildDamageSectionComponent",
}
MAP = "MapTargetingState"
TELEPORT = "ChooseTeleportSpot_StateComponent"
MAP_CLASSES = {
    MAP: _state("StateComponent_RangeLimited_MultiMapTargeting"),
    TELEPORT: _state("ChooseMapLocationOnNavMesh_StateComponent"),
}
VOICE = {"AttackerAnnouncer", "DefenderAnnouncer"}
ANNOUNCER = ("/Game/Audio/VOComponent/CharacterVOComponents/"
             "AnnouncerVOComponent.AnnouncerVOComponent_C")
BASE_VOICE = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C"
KILL_ASSIST = {"WaitForInitialKillOrAssistState", "TimedWaitForKillOrAssistState",
               "FightingState_WaitForKillOrAssist"}
WAIT_KILL = _state("StateComponent_WaitForKillOrAssist")
KILL_CHILD = _state("StateComponent_WaitForKillOrAssist_Smonk_Child")
DAGGERS = {"ProjectileFireState", "BurstProjectileFireState"}
FIRE_CLASS = _state("FireProjectileMulticastWithManualError_StateComponent")
FIRE_BASE = _state("FireProjectileMulticast_StateComponent")
HITSCAN = {"Suppression_WaitUntilHitscanEquippableFiredState", "SlowRound_WaitUntilHitscanEquippableFiredState"}
WEAPON = _state("StateComponent_WaitUntilHitscanEquippableFired")
STATE = SHOOTER + "EquippableStateMachineComponent"
CURRENT = ("CurrentState", 4056670932)
TRAP = SHOOTER + "TrapComponent"
TRAP_BUILDS = {"11.07", "11.09", "12.01", "12.04", "12.08", "13.01", "13.02",
               "13.04", "13.05", "13.10", "13.11"}
TRAPS = {"Trap Component": TRAP_BUILDS, "TrapComp": TRAP_BUILDS | {"11.11", "12.03", "china-13.11"}}
# Keep transition codes numeric. Code 6 can coincide with actor close
# without a replicated state write. Do not manufacture a new state row.
TRAP_CODES = {
    "TrapComp": {"GameObject_Nox_WallTrap_C": {2, 3, 4, 5}, "GameObject_Pine_Q_SeizeTrap_C": {2, 4, 5, 6}},
    "Trap Component": {"GameObject_Nox_StealthingTrap_Flash_2_C": {2, 4, 5, 6}},
}
RESETS = {
    "Ability State Machine (EquippableStateMachine)", "BoostStateMachine", "CloakStateMachine",
    "EquipStateMachine", "FizzleTimerStateMachine", "Gun_StateMachine", "LaserStateMachine",
    "ProjectileStateMachine", "Resume_StateMachine", "RewindStateMachine", "SelectBounceStateMachine",
    "SelfResStateMachine", "Slide_StateMachine", "SpontaneousEquip_StateMachine", "Sprint_StateMachine",
    "StateMachine_Priming", "SuppressionRoundsStateMachine", "TargetingToggle_StateMachine",
    "TimerStateMachine", "UseAbilityStateMachine", "ZoomStateMachine",
}
TIMER = SHOOTER + "SyncedTimerComponent"
TIMERS = {
    "ActiveTimer", "BeforePostRoundTransitionSyncTimer", "BlindWindup", "BounceExplosionTimer",
    "Bubble Timer", "BubbleTimer", "ChaseSelfDestructTimer", "ContractTimer", "Dagger Explosion Timer",
    "DestroyTimer", "DetonationSyncedTimer", "DropGunsTimer", "EndJamTimer", "EndTelegraph", "ExpandTimer",
    "Explosion Timer", "Explosion Windup", "Explosion Windup Timer", "ExplosionDelayTimer", "FirstFlashTimer",
    "Flash Duration Increase Timer", "FlashWindup", "FuseTimer", "HatTravelDelay", "InitialFuseTimer",
    "PostSeekSelfDestructTimer", "PreExplosionSyncedTimer", "ReactivationTimer", "RedirectFuseTimer",
    "RestealthTimer", "SeekExplosionWindupTimer", "SeekSelfDestructTimer", "Self Destruct Timer",
    "SelfDestructSyncedTimer", "StartDelay", "SyncedTimerInitial", "Telegraph Timer",
    "WallSpawnSyncedTimerComp", "WindupDelayTimer", "WindupTimer",
}
DURATION_TIMERS = {"ActiveTimer", "ContractTimer", "DestroyTimer", "DropGunsTimer",
                   "EndTelegraph", "ExpandTimer", "ReactivationTimer"}
STOP_TIMERS = {"BeforePostRoundTransitionSyncTimer", "ContractTimer", "EndTelegraph",
               "Explosion Timer", "InitialFuseTimer", "RestealthTimer"}
LEAVES = (DAMAGE_CLASSES.keys() | MAP_CLASSES.keys() | VOICE | RESETS | TIMERS
          | KILL_ASSIST | DAGGERS | HITSCAN | TRAPS.keys() | state.PROFILES.keys())

# Statically placed actors have no class path on their actor open. Require
# their exact level, instance naming convention and measured branch set.
ASCENT = {"11.06", "12.08", "12.10", "12.11", "13.01", "13.02", "13.04", "13.05", "13.10", "13.11"}
PLUMMET = {"13.01", "13.02", "13.04", "13.05", "13.06", "13.10", "13.11", "china-13.11"}
TRIAD = {"11.07", "11.09", "11.10", "12.00", "12.02", "12.04", "12.05", "13.01", "13.02", "13.04",
         "13.05", "13.06", "13.08", "13.10", "13.11", "china-13.11"}
JULIETT = {"11.11", "13.01", "13.02", "13.04", "13.05", "13.06", "13.10", "13.11"}
SHOOTABLE = "RespawningPlummetShootable3"
SHOOTABLE_PREFIX = SHOOTABLE + "_UAID_"
PANEL = "MyButton_C"
PANEL_PREFIX = PANEL + "_UAID_"
PANEL_PLAYS = {"13.01", "13.02", "13.04", "13.05", "13.06"}
GYM = "/Game/Environment/Plummet/Blueprints/GymControlPanel.GymControlPanel_C"
USABLE = SHOOTER + "UsableComponent"
PANEL_SLOTS = {GYM: 15, GYM + CNC: 2, USABLE: 9}
# Static names select a declaration to check, never an inferred actor class.
AUDIO_GROUPS = {
    "Bonsai_Audio": (
        {"11.08", "11.10", "12.01", "12.05", "12.08", "13.01", "13.02"},
        (
            "AmbAud_Bonsai_ASewer_Drips", "AmbAud_Bonsai_BSite_RadGenerator",
            "AmbAud_Bonsai_BSite_RadGenerator_Rnd1", "AmbAud_Bonsai_DefBPath_Gusts",
            "AmbAud_Bonsai_MidVent_Vent", "AmbAud_Bonsai_defBPath_Birds", "AmbAud_MP_Bonsai_ASewer_Pipes",
            "AmbAud_MP_Bonsai_ASewer_Pipes_LNG", "AmbAud_MP_Bonsai_ASewer_Pipes_Rnd1",
        ),
    ),
    "Bonsai_Audio_Spatial": (
        {"11.08", "11.10", "12.01", "12.05", "12.08", "13.01", "13.02"},
        (
            "TrainAnnouncer_AmbientAudio_1",
        ),
    ),
    "Canyon_Audio": (
        {"12.05", "12.08", "12.09", "13.00", "13.01", "13.02"},
        (
            "AmbAud_Canyon_AHall_BrokenTeleport", "AmbAud_Canyon_ASite_Industrial",
            "AmbAud_Canyon_AtkSpawn_SecurityBooth", "AmbAud_Canyon_BSite_HydroTank",
            "AmbAud_Canyon_BSite_HydroTank_Rnd1", "AmbAud_Canyon_DefSideSpawn_RadPump",
            "AmbAud_Canyon_DefSpawn_RadReactor", "AmbAud_Canyon_DefSpawn_RadReactor_Rnd1",
            "AmbAud_Canyon_OS_Birds", "AmbAud_Canyon_OS_Birds_02",
            "AmbAud_MultiP_Canyon_AtkSideBridge_SplitWorld_Gust",
            "AmbAud_MultiP_Canyon_AtkSpawn_SplitWorld_Gusts", "AmbAud_canyon_ARope_RadPipe",
        ),
    ),
    "Foxtrot_Audio": (
        {"11.06", "12.00", "12.06", "12.07", "13.01", "13.02", "13.04", "13.05", "13.10"},
        (
            "AmbientAudio_Breeze_Def_Pipe2_5",
        ),
    ),
    "Infinity_Audio": (
        {"11.09", "11.11", "12.01", "12.03", "13.01", "13.02"},
        (
            "AmbAud_Infinity_DHall_OldTech", "AmbAud_Infinity_OS_Birds_Single_12",
            "AmbAud_Infinity_OS_Cave_Air", "AmbAud_Infinity_OS_Cave_Air2_7",
            "AmbAud_Infinity_OS_Cave_Rolling2", "AmbAud_Infinity_OS_Cave_Steam",
            "AmbAud_Infinity_OS_Cave_Steam2", "AmbAud_Infinity_OS_Cave_rolling",
            "AmbAud_Infinity_OS_Cave_wind", "AmbAud_Infinity_OS_Cave_wind_Rnd1",
        ),
    ),
    "Pitt_Audio": (
        {"11.10", "12.00", "12.04", "12.09", "13.01", "13.02"},
        (
            "Pitt_AmbientAudio_Amphitheatre_VO_1", "Pitt_AmbientAudio_Bells_Distant_A1_1",
            "Pitt_AmbientAudio_Bells_Distant_A2_1", "Pitt_AmbientAudio_Bells_Distant_B1_1",
            "Pitt_AmbientAudio_Bells_Distant_B2_1", "Pitt_AmbientAudio_Bells_Local_1",
            "Pitt_AmbientAudio_Cathedral_VO_1", "Pitt_AmbientAudio_Garden_VO_1",
            "Pitt_AmbientAudio_HiTide_1", "Pitt_AmbientAudio_Museum_VO_1",
            "Pitt_AmbientAudio_Portal_Break_1", "Pitt_AmbientAudio_Shop_Music_1",
            "Pitt_AmbientAudio_TrainVO_1", "Pitt_AmbientAudio_WhalesA_1", "Pitt_AmbientAudio_WhalesB_1",
        ),
    ),
    "Rook_Art_VFX": (
        {"11.08", "12.02", "12.04", "13.01", "13.02"},
        (
            "ChildActor_GEN_VARIABLE_AmbientAudio_C_CAT_2",
            "ChildActor_GEN_VARIABLE_AmbientAudio_C_CAT_3",
        ),
    ),
    "Rook_Audio": (
        {"11.08", "12.02", "12.04", "13.01", "13.02"},
        (
            "AmbientAudio2-_Rook_Server",
        ),
    ),
    "Triad_Audio": (
        {"11.07", "11.09", "11.10", "12.00", "12.02", "12.04", "12.05", "13.01", "13.02"},
        (
            "AmbientAudioTriad_C_Horn_Gusts_1",
        ),
    ),
}
AUDIO_LEVELS = {name: (path, builds) for path, (builds, names) in AUDIO_GROUPS.items() for name in names}
DOOR = "TimedDoorEvac5_0"
BARRIER = "SoundBarrierMarker7"
POT = "BP_Pot_29"
OBJECT_LEVELS = {
    DOOR: ("Foxtrot_Art_A_Tunnel", {"11.06"}),
    BARRIER: ("Infinity_Barriers", {"12.03"}),
    POT: ("Duality_Art_Mid", {"11.06", "11.09", "12.03", "12.07", "13.01", "13.05", "13.11"}),
    "BP_Destructible_Snowman_B1": ("Port_Art_AtkSpawn", {"13.01", "13.02", "13.04", "13.05", "13.10"}),
    "BP_Destructible_Snowman_A2": ("Port_Art_DefPathB", {"13.01", "13.05"}),
    "BP_Destructible_Snowman_B2": ("Port_Art_VFX", {"13.05"}),
    "BP_Destructible_BASE8_0": ("Canyon_BackPathToB", {"13.01"}),
}
EVAC = "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C"
SOUND = "/Game/Blueprint/SoundBarrier.SoundBarrier_C"
POT_CLASS = "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C"
BREAKABLE = "/Game/VFX/Blueprint/BP_Destructible_BASE.BP_Destructible_BASE_C"
OBJECT_SLOTS = {EVAC: 22, SOUND: 16, POT_CLASS: 15, BREAKABLE: 15}
LEVELS = {
    **AUDIO_LEVELS,
    **OBJECT_LEVELS,
    "RespawningWallPlate2_2": ("Triad_Gameplay", TRIAD),
    "RespawningWallPlate2_7": ("Ascent_Gameplay_Dynamic", ASCENT),
    SHOOTABLE: ("Plummet_Gameplay", PLUMMET),
    PANEL: ("Plummet_Art_PreroundSequences", PLUMMET),
    "Switch_BlackMarket_3": ("Foxtrot_Gameplay", {"11.06"}),
    "Switch_BlackMarket_5": ("Juliett_Gameplay", JULIETT),
    "B_Site_Door_Switch_0": ("Ascent_Gameplay_Dynamic", ASCENT),
    "BombDestination2_1": ("Plummet_Mode_BombMode", PLUMMET),
}
WALL = "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C"
PLUM = "/Game/Environment/Plummet/Blueprints/RespawningPlummetShootable.RespawningPlummetShootable_C"
SWITCH = "/Game/Interactable/Switch_BlackMarket_2.Switch_BlackMarket_2_C"
DESTRUCTIBLE = "/Game/Interactable/RespawningDestructible.RespawningDestructible_C"
DESTINATION = "/Game/GameModes/Bomb/BombDestination.BombDestination_C"


def level_key(name):
    for base, prefix in ((SHOOTABLE, SHOOTABLE_PREFIX), (PANEL, PANEL_PREFIX)):
        if name.startswith(prefix):
            if not re.fullmatch(r"[A-F0-9]{18}_[0-9]{10}", name[len(prefix):]):
                raise WireError("level_instance")
            return base
        if name == base:
            raise WireError("level_instance")
    return name if name in LEVELS else None


@dataclass(frozen=True)
class Function:
    name: str
    checksum: int
    # None denotes a true zero-bit command. A parameterized call still
    # carries a checksum flag and root terminator when it sends no members.
    declaring_class: str | None = None
    fields: tuple = ()
    nested: tuple = ()
    optional: tuple = ()

    @cached_property
    def path(self):
        if self.declaring_class:
            return f"{self.declaring_class}:{self.name}"
        return None

    @cached_property
    def handle_sequences(self):
        """The supported layouts include every field or omit all optional fields."""
        full = tuple(i for i, _, _ in self.fields)
        return full, tuple(i for i in full if i not in self.optional)

    def handles(self):
        return self.handle_sequences[0]


LIFE = Function("MulticastNotifySetLife", 34054743, SHOOTER + "DamageSectionComponent",
                ((0, "NewLife", 483411744), (1, "bNewAlive", 3653658445)), optional=(0,))
DAMAGE = {
    0: Function("MulticastClearDamageOwner", 3028079814),
    1: Function("MulticastSetNewDamageOwner", 3554924304, SHOOTER + "AttachedDamageSectionComponent",
                ((0, "NewDamageOwner", 860202361),)),
    2: LIFE,
}
MAP_COMPONENT = SHOOTER + "MapTargetingStateComponent"
CLOSE = Function("ClientMapClosed", 1788383080)
POINTS = Function("MulticastRespondToValidMapClick", 963423239, MAP_COMPONENT,
                  ((0, "WorldLocation", 2052180909),), ((1, "WorldLocation", 3965480401),))
MAP_OLD = {0: CLOSE, 2: POINTS}
MAP_NEW = {
    0: CLOSE,
    1: Function("MulticastClearClickedLocations", 3019433521, MAP_COMPONENT,
                ((0, "bShouldPlayFXC", 3845285),), optional=(0,)),
    3: POINTS,
    4: Function("MulticastRespondToValidSingleMapClick", 3690958569, MAP_COMPONENT,
                ((0, "ClickedLocation", 975869058),)),
    5: Function("MulticastStopClickedLocationsFXCs", 1508343430),
}
RESET = Function("ClientResetStateMachine", 248682106)
TRANSITION = Function("MulticastTransitionToState", 1108685700, TRAP, ((0, "NewState", 1194457553),))
TRAP_SLOTS = {TRAP: 4, TRAP + CNC: 1, TRANSITION.path: 2}
EXPIRE = Function("MulticastSetNetExpireTime", 3142790753, TIMER, ((0, "NewNetExpireTime", 1476346269),))
DURATION = Function("MulticastSetTimerDuration", 223095281, TIMER,
                    ((0, "NewDuration", 4069010149),), optional=(0,))
STOP = Function("MulticastStopTimer", 3257744030)
KILL = Function("MulticastKillOrAssist", 2951381711, WAIT_KILL,
                ((0, "VictimCharacter", 2912315680), (1, "Response", 1483554659)), optional=(1,))
PROJECTILE = Function("Multicast Fire Projectiles", 2592751992, FIRE_BASE,
                      ((0, "ProjectileFired", 70747543), (1, "FiringLocation", 3359985314),
                       (2, "FiringDireciton", 1978525106)))
FIRED = Function("OnWeaponFired", 3429669685, WEAPON,
                 ((0, "249", 3835149061), (1, "Translation", 936101465), (2, "Scale3D", 3465372300),
                  (3, "DamageResponseList", 3486549140)), ((4, "DamageResponseList", 3206886424),),
                 optional=(3,))

ROUND = Function("RoundBeginBroadcast", 3486129426)
PHASE = (0, "NewPhase", 3954716686)
CAUSER = (0, "DamageCauser", 60302591)
ANIMATE = Function(" MulticastPlayAnimation", 845264923)  # The leading space is on the wire.
REWIND = Function("MulticastResetAnimation", 1810483604)
LIGHT_OFF = Function("ToggleLightOff", 3995605328)
LIGHT_ON = Function("ToggleLightOn", 3904026802)
_RANDOM = ((0, "RandomInt", 1312762680),)
AMBIENT = Function("MulticastPlayAmbientAudio", 3961977633,
                   "/Game/Audio/Core/AmbientAudio.AmbientAudio_C", _RANDOM)
MULTI_POSITION = "/Game/Audio/Core/AmbientAudio_MultiPosition.AmbientAudio_MultiPosition_C"
BREEZE = Function("PlayAmbientAudio", 3670618462,
                  "/Game/Audio/Aud_Blueprints/Aud_AmbientAudio/Breeze/"
                  "AmbientAudio_Breeze_Def_Pipe.AmbientAudio_Breeze_Def_Pipe_C", _RANDOM)
AUDIO_PARAM_SLOTS = {AMBIENT.path: 3, BREEZE.path: 2}
GAMEPLAY = Function("ClientOnGameplayActiveChanged", 1168330605, SOUND,
                    ((0, "NewGameplayActive", 3205120279),), optional=(0,))
BREAK = Function("Break", 814547396)
DOOR_BEGIN = Function("MulticastRoundBegin", 3153099415)


def _level_layout(key, build):
    if build not in LEVELS[key][1]:
        raise WireError("unvalidated_build")
    if key in OBJECT_LEVELS:
        if key == DOOR:
            return EVAC + CNC, 1, {0: DOOR_BEGIN}
        if key == BARRIER:
            return SOUND + CNC, 1, {0: GAMEPLAY}
        return (POT_CLASS if key == POT else BREAKABLE) + CNC, 1, {0: BREAK}
    if key == PANEL:
        commands = {1: Function("StopSequence", 527431051)}
        if build in PANEL_PLAYS:
            commands[0] = Function("PlaySequence", 3976706528)
        return GYM + CNC, 2, commands
    if key in AUDIO_LEVELS:
        function = BREEZE if AUDIO_LEVELS[key][0] == "Foxtrot_Audio" else AMBIENT
        # Five allowlisted Bonsai/Canyon instances share the base parameter
        # group. Their level also declares the MultiPosition ClassNetCache.
        cache = MULTI_POSITION if key.startswith(("AmbAud_MP_", "AmbAud_MultiP_")) else function.declaring_class
        return cache + CNC, 1, {0: function}
    if key == "BombDestination2_1":
        return DESTINATION + CNC, 3, {
            1: Function("MulticastActivateBombSiteEffects", 3193933256, DESTINATION,
                        ((0, "BombLocation", 1543508200),)),
            2: Function("MulticastCleanupActiveEffects", 3632722687),
        }
    if key == SHOOTABLE:
        return PLUM + CNC, 4, {
            0: Function("MulticastRoundBegin", 3153099415),
            1: Function("OnPhaseChangeEvent", 314737066, PLUM, (PHASE,)),
            2: Function("OnDie", 2178076575, DESTRUCTIBLE, (CAUSER,)),
            3: ROUND,
        }
    if key.startswith("RespawningWallPlate"):
        commands = {0: Function("OnPhaseChangeEvent", 314737066, WALL, (PHASE,)), 2: ROUND}
        if build in {"11.07", "11.09", "11.10", "12.00"}:
            commands[1] = Function("OnDie", 2178076575)
        elif build in {"12.02", "12.05", "13.01", "13.02", "13.04", "13.05", "13.06",
                       "13.08", "13.10", "13.11", "china-13.11"}:
            commands[1] = Function("OnDie", 2178076575, DESTRUCTIBLE, (CAUSER,), optional=(0,))
        return WALL + CNC, 3, commands
    if build in {"11.06", "11.11"}:
        return SWITCH + CNC, 6, {
            0: ANIMATE, 1: Function("BroadcastUseSound", 2564343136), 2: Function("DeathSwitch", 2975780449),
            3: REWIND, 4: LIGHT_OFF, 5: LIGHT_ON,
        }
    return SWITCH + CNC, 4, {0: ANIMATE, 1: REWIND, 2: LIGHT_OFF, 3: LIGHT_ON}


def voice(build):
    """Three witnessed revisions. The two stable Blueprint member names
    include asset editor identifiers supplied by the declaration."""
    timeout = 5 if build <= "11.09" else 6
    priority = 3577416193 if build <= "12.07" else 2146801015
    seed = 12 if timeout == 5 else 13 if build <= "12.07" else 14
    return Function("TriggerVOLineToAll", 1677810941, BASE_VOICE, (
        (0, "Event", 2578340958), (1, "Priority", priority), (2, "ToSelf", 733345932),
        (3, "ToAllies", 1572189330), (4, "ToEnemies", 58381699), (timeout, "QueueTimeout", 2140361407),
        (timeout + 2, "AkSwitchArray", 529631908), (seed, "RandomSeed", 421145256),
    ), (
        (timeout + 3, "Group_4_2284C73E48C4CFE92376BB9EBCB23D16", 4015796765),
        (timeout + 4, "State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A", 90970890),
    ))


def layout(leaf, replay_build):
    """Return a fresh command map for callers inspecting a measured layout."""
    _, path, slots, functions = resolve_layout(leaf, replay_build)
    return path, slots, dict(functions)


def resolve_layout(leaf, replay_build):
    """Read-only layout for decoding. Never cache per-replay actor evidence."""
    build = replay_build.removeprefix(PREFIX)
    if not replay_build.startswith(PREFIX) or build not in BUILDS:
        raise WireError("unvalidated_build")
    # Validate instance suffixes before collapsing them to the measured key.
    return _layout(level_key(leaf) or leaf, build)


@lru_cache(maxsize=512)
def _layout(key, build):
    level = key in LEVELS
    path, slots, functions = (_level_layout if level else _component_layout)(key, build)
    return level, path, slots, MappingProxyType(functions)


def _component_layout(leaf, build):
    if leaf in state.PROFILES:
        measured = state.signatures(leaf, build)
        return (measured[0].path + CNC, measured[0].slots,
                {cmd.handle: Function(cmd.name, cmd.checksum) for cmd in measured})
    if leaf in VOICE:
        return ANNOUNCER + CNC, 3, {1: voice(build)}
    if leaf in TIMERS:
        functions = {0: EXPIRE}
        if leaf in DURATION_TIMERS:
            functions[1] = DURATION
        if leaf in STOP_TIMERS:
            functions[2] = STOP
        return TIMER + CNC, 3, functions
    if leaf in RESETS:
        return STATE + CNC, 1, {0: RESET}
    if leaf in TRAPS:
        if build not in TRAPS[leaf]:
            raise WireError("unvalidated_build")
        return TRAP + CNC, 1, {0: TRANSITION}
    if build in ("12.10", "12.11", "13.00"):
        raise WireError("unvalidated_build")
    if leaf in DAMAGE_CLASSES:
        path = DAMAGE_CLASSES[leaf] + CNC
        if leaf == HEALTH:
            return path, 1, {0: LIFE}
        return path, 3, {2: LIFE} if leaf == PREVENT else DAMAGE.copy()
    if leaf in MAP_CLASSES:
        if leaf == MAP and build == "12.05":
            raise WireError("unvalidated_build")
        path = MAP_CLASSES[leaf] + CNC
        return (path, 6, MAP_OLD.copy()) if build <= "12.04" else (path, 12, MAP_NEW.copy())
    if leaf in KILL_ASSIST:
        # Every first timed call coincides with introduction of the base
        # cache. Both groups have the same function name, checksum and width.
        cache = WAIT_KILL if leaf == "TimedWaitForKillOrAssistState" else KILL_CHILD
        return cache + CNC, 4, {0: KILL}
    if leaf in DAGGERS:
        return FIRE_CLASS + CNC, 1, {0: PROJECTILE}
    if leaf in HITSCAN:
        return WEAPON + CNC, 2, {0: FIRED}
    raise WireError("unvalidated_component")
