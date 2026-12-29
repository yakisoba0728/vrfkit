"""Main-stream state machines, poses, projectiles and smoke zones.

A body, its ability and its projectile have different actor channels. The
two state machines are components of the item. Each reference is scoped to
its own actor or component before it can participate in a comparison.
"""
from __future__ import annotations

from collections import defaultdict
from typing import NamedTuple

from ability_classes import ABILITY_CLASSES
from ability_lineage import Lifetime, Position
from ability_resources import MAGE, WRAITH
from atomic_io import strict_json_loads
from combat_reports import _typed
from continuous_values import scalar, small
from effect_links import REFERENCES, actor_ref, witness
from export_scan import character_asset, release_builds
from inventory_slots import row_reference
from reload_evidence import CURRENT, MACHINE, STATE_MACHINE
import recovered_rpcs
import rpc_signatures as sig
from wire_bits import ExactBits, WireError, check_typed_column, empty_payload, field_scope, same_coordinates

PREFIX = "++Ares-Core+release-"
EARLY = {PREFIX + "11." + v for v in ("06", "07", "08", "09", "10", "11")}
MIDDLE = {PREFIX + "12." + v for v in ("00", "01", "02")}
MAGE_BUILDS = {PREFIX + v for v in ("12.00", "13.01", "13.02", "13.04", "13.05", "13.10", "13.11", "china-13.11")}
WRAITH_BUILDS = EARLY | MIDDLE | MAGE_BUILDS | {PREFIX + v for v in ("12.04", "12.05", "12.07", "13.06", "13.08")}
PAWNS = {WRAITH: "/Game/Characters/Wraith/Wraith_PC.Wraith_PC_C",
         MAGE: "/Game/Characters/Mage/Mage_PC.Mage_PC_C"}
PROJECTILES = {
    WRAITH: "/Game/Characters/Wraith/S0/Ability_4/Projectile_Wraith_4_Smoke.Projectile_Wraith_4_Smoke_C",
    MAGE: "/Game/Characters/Mage/S0/Ability_E/Projectile_Mage_E_WorldSmoke.Projectile_Mage_E_WorldSmoke_C",
}
ZONES = {WRAITH: PROJECTILES[WRAITH].replace("Projectile_", "Zone_"),
         MAGE: PROJECTILES[MAGE].replace("Projectile_", "GameObject_")}
ITEMS = {path: item for item in PAWNS for path in (item, PAWNS[item], PROJECTILES[item], ZONES[item])}
CNC = "_ClassNetCache"
STOP = "MulticastStopProjectile"
SHIELD = "MulticastCreateShield"
DISMISS = "MulticastStartEndTelegraphAndDestroySmoke"
RPC = {PROJECTILES[WRAITH] + CNC: {STOP: (4, 3372807587)},
       PROJECTILES[MAGE] + CNC: {STOP: (3, 3372807587)},
       ZONES[MAGE] + CNC: {SHIELD: (0, 2303833469), DISMISS: (1, 2820824524)}}
MOTION = "ReplicatedMovement"
MOVING = {**REFERENCES, MOTION: (10, 2749104612)}
POSE = "bCrouchHeld"
CLOCK = "AuthStartWorldTime"
STATES = {CURRENT: (2, 4056670932), CLOCK: (4, 3155614714)}
TOGGLE = "TargetingToggle_StateMachine"
MACHINES = (STATE_MACHINE, TOGGLE)
EQUIP, RELEASE = "EquipDelayState", "UnequipDelayState"
UP, DOWN = "RespondToEventState_IncreasingCharge", "RespondToEventState_DecreasingCharge"
WAIT = "TargetingToggle_WaitForUnequip"
TARGETS = {WAIT, "TargetingToggle_WaitForEquipState", "TargetingToggle_TargetViewMode", "TargetingToggle_NormalMode"}
BASIC = {EQUIP, RELEASE, UP, DOWN, "EquipAbilityState", "InactiveState", "RespondToEventState_StartCast", "UnequipState"}
REACTIVATE = {"Reactivate_EquipState", "Reactivate_ReactivateTimeState", "Reactivate_RespondToInputState",
              "Reactivate_UnequipState"}


def pose_slot(build):
    return 51 if build in EARLY else 53 if build in MIDDLE else 58


def _vector(bits):
    width = bits.read(6)
    if not bits.read(1) or not width:
        raise WireError("smoke_vector")
    sign = 1 << (width - 1)
    vector = {axis: (bits.read(width) ^ sign) - sign for axis in "xyz"}
    if width != 1 + max((x if x >= 0 else ~x).bit_length() for x in vector.values()):
        raise WireError("smoke_width")
    return vector


def _angle(bits):
    if not bits.read(1):
        return 0.
    byte = bits.read(8)
    if not byte:
        raise WireError("smoke_angle")
    return byte * (360 / 256)


def _motion(row):
    # The measured variants use whole units, byte rotations and no
    # physics extensions. Require the complete typed rendering as well.
    _typed(row, "value_str")
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    if bits.read(4) or bits.end % 8 and bits.raw[-1] >> (bits.end % 8):
        raise WireError("smoke_flags_or_padding")
    location = _vector(bits)
    rotation = {k: _angle(bits) for k in ("pitch", "yaw", "roll")}
    velocity = _vector(bits)
    bits.finish()
    if rotation["roll"] or (row["group_path"] in ZONES.values()
                            and (any(rotation.values()) or any(velocity.values()))):
        raise WireError("smoke_motion_variant")
    expected = dict(location=location, rotation=rotation, linear_velocity=velocity, angular_velocity=None,
                    simulated_physics_sleep=False, rep_physics=False, server_frame=None, server_physics_handle=None)
    try:
        rendered = strict_json_loads(row["value_str"])
    except (RecursionError, ValueError) as error:
        raise WireError("smoke_motion_json") from error
    if (rendered != expected or rendered["simulated_physics_sleep"] is not False or rendered["rep_physics"] is not False
            or any(type(x) is bool for k in ("location", "rotation", "linear_velocity") for x in rendered[k].values())):
        raise WireError("smoke_motion_value")
    return expected


def _state(registry, actor, item, component, row):
    if row["field_name"] == CLOCK:
        _typed(row, "value_f64")
        seconds = scalar(row, "<f", "value_f64")
        if seconds < 0:
            raise WireError("smoke_time")
        return seconds, None
    _typed(row, "value_i64")
    value = row_reference(row)
    if not value:
        return 0, None
    path, outer = registry.get(value, (None, None))
    valid = TARGETS if component == TOGGLE else BASIC | REACTIVATE if item == MAGE else BASIC
    if value & 1 or outer != actor or path not in valid:
        raise WireError("smoke_state")
    return value, path


class Decoder:
    def __init__(self, roster):
        self.roster = roster

    def _read(self, row, actor, component, outer):
        r = self.roster
        g, n, h = row["group_path"], row["field_name"], row["handle"]
        a, obj = row["actor_net_guid"], row["object_net_guid"]
        path = actor and actor["class_path"]
        item = ITEMS.get(path)
        if (not item or not same_coordinates(row, row) or not a or a & 1 or actor["channel_index"] != row["channel_index"]
                or r.build not in (MAGE_BUILDS if item == MAGE else WRAITH_BUILDS)):
            raise WireError("smoke_actor")
        if path == item:
            if g != MACHINE or not obj or obj & 1 or outer != a or component not in MACHINES:
                raise WireError("smoke_machine")
            slots = STATES
        elif obj is not None or (g or "").removesuffix(CNC) != path:
            raise WireError("smoke_origin")
        elif g in RPC:
            slots = RPC[g]
        elif path == g == PAWNS[item]:
            slots = {POSE: (pose_slot(r.build), 1111509696)}
        elif g == path and path in (PROJECTILES[item], ZONES[item]):
            slots = MOVING
        else:
            raise WireError("smoke_group")
        if n not in slots or (h, row["compatible_checksum"]) != (slots[n][0], None if g in RPC else slots[n][1]):
            raise WireError("smoke_member")
        if r.declared.get(g, {}).get(h) != (n, slots[n][1]):
            raise WireError("smoke_declaration")
        if g in RPC:
            if n == DISMISS and r.build == PREFIX + "13.10":
                raise WireError("smoke_call_build")
            _typed(row, None)
            if not empty_payload(row):
                raise WireError("smoke_marker")
            return True, None
        if n == MOTION:
            return _motion(row), None
        if n == POSE:
            _typed(row, "value_bool")
            return bool(small(row, 1, "value_bool")), None
        if n in REFERENCES:
            _typed(row, "value_i64")
            guid = actor_ref(row, r.declared)
            if guid & 1 or not guid and (g, n) != (ZONES[MAGE], "Owner"):
                raise WireError("smoke_reference")
            return guid, None
        return _state(r.registry, a, item, component, row)

    def observe(self, i, row):
        actor = self.roster.actors.at(row["actor_net_guid"], row)
        component, outer = self.roster.registry.get(row["object_net_guid"], (None, None))
        try:
            value, state = self._read(row, actor, component, outer)
            status = "decoded"
        except WireError as error:
            value, state, status = None, None, str(error)
        return dict(witness(row, i, value), status=status, class_path=actor and actor["class_path"],
                    actor_open_ordinal=actor and actor["physical_row_ordinal"], component_path=component, state_path=state)


# The rendered numeric name is specific to this parent and these six
# descendants. PendingState, SmokeDuration and later removal cues are separate.
OPENING_ZONES = frozenset(character_asset(p) for p in (
    "Iris/S0/Ability_E/GameObject_Iris_E_Smoke",
    "Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke",
    "Sarge/S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW",
    "Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke",
    "Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS",
    "Wraith/S0/Ability_4/Zone_Wraith_4_Smoke",
))
OPENING_BUILDS = release_builds("13.10 13.11 china-13.11")
OPENING_SLOT = ("200", 2250887200)


def opening_state(row, roster, *, scope=None) -> int:
    """Return the measured opening code. No end or opacity follows from this field."""
    path = row["group_path"]
    opened = roster.actors.on_channel(row)
    if (roster.build not in OPENING_BUILDS or not field_scope(row, scope) or not same_coordinates(row, row)
            or path not in OPENING_ZONES or not opened or opened["class_path"] != path
            or not row["actor_net_guid"] or row["actor_net_guid"] & 1 or row["object_net_guid"] is not None
            or row["handle"] != 15 or (row["field_name"], row["compatible_checksum"]) != OPENING_SLOT
            or roster.declared.get(path, {}).get(15) != OPENING_SLOT):
        raise WireError("smoke_state_identity")
    check_typed_column(row, "value_i64", "smoke_state_projection")
    value = small(row, 3, "value_i64")
    if value != 1:
        raise WireError("smoke_state_code")
    return value


# The order in this tuple is the public program order. The commands retain
# their own physical order, including a stop or a later reprogramming.
SMOKE_TIMERS = ("ExpandTimer", "ActiveTimer", "EndTelegraph", "ContractTimer", "DestroyTimer")
# The class catalogue is checked before its exact leaf can match.
TIMER_RECEIVERS = {
    "GameObject_Iris_E_Smoke_C": SMOKE_TIMERS,
    "GameObject_Mage_E_WorldSmoke_C": SMOKE_TIMERS,
    "GameObject_Rift_E_SmokeZone_C": SMOKE_TIMERS,
    "GameObject_Rift_E_SmokeZone_Fake_C": ("ExpandTimer", "ActiveTimer", "ContractTimer", "DestroyTimer"),
    "GameObject_Sarge_4_Smoke_ProductionNEW_C": SMOKE_TIMERS,
    "GameObject_Smonk_NewSmoke_C": SMOKE_TIMERS,
    "GameObject_Smonk_NewSmoke_PDS_C": SMOKE_TIMERS,
    "GameObject_Wushu_4_SmokeZone_C": SMOKE_TIMERS,
    "Zone_Wraith_4_Smoke_C": SMOKE_TIMERS,
    "GameObject_Nox_StealthingTrap_Flash_2_C": ("BlindWindup", "RestealthTimer"),
    "Projectile_C_Grenadier_Flash_C": ("BounceExplosionTimer", "Explosion Timer", "Telegraph Timer"),
    "Projectile_C_Grenadier_Flash_Underhand_C": ("BounceExplosionTimer", "Explosion Timer", "Telegraph Timer"),
    "Projectile_E_Aggrobot_DiscTurret_PowerWave_C": ("Bubble Timer", "Self Destruct Timer"),
    "Patch_Aggrobot_C_ExplodeyPatch_C": ("BubbleTimer", "SyncedTimer"),
    "Pawn_Aggrobot_SeekerNade_C": ("ChaseSelfDestructTimer", "SeekExplosionWindupTimer", "SeekSelfDestructTimer"),
    "Gameobject_Grenadier_E_SuppressionPulse_C": ("Dagger Explosion Timer",),
    "Projectile_Cashew_Q_ShellShockGrenade_Bounce_C": ("DestroyTimer", "Explosion Windup", "SyncedTimer"),
    "Projectile_Cashew_Q_ShellShockGrenade_C": ("DestroyTimer", "Explosion Windup", "SyncedTimer"),
    "Projectile_Phoenix_E_FlareCurve_Synced_C": ("DetonationSyncedTimer", "PreExplosionSyncedTimer"),
    "Projectile_Phoenix_E_FlareCurve_Synced_Right_C": ("DetonationSyncedTimer", "PreExplosionSyncedTimer"),
    "GameObject_Paprika_X_LevitateZone_C": ("DropGunsTimer",),
    "Gameobject_Nox_DisarmPulse_C": ("EndJamTimer", "StartDelay"),
    "Pawn_Stealth_4_Decoy_V2_C": ("Explosion Windup Timer",),
    "GameObject_Cashew_Q_ShellShockGrenade_C": ("ExplosionDelayTimer", "WindupDelayTimer"),
    "GameObject_Guide_E_HawkFlash_FlashSource_C": ("FirstFlashTimer",),
    "Projectile_Guide_E_HawkFlash_C": ("Flash Duration Increase Timer",),
    "Projectile_Paprika_Q_RedirectFlash_C": ("FlashWindup", "InitialFuseTimer", "RedirectFuseTimer"),
    "Projectile_Paprika_Q_RedirectFlash_Underhand_C": ("FlashWindup", "InitialFuseTimer", "RedirectFuseTimer"),
    "Projectile_Smonk_DecayNade_C": ("FuseTimer",),
    "GameObject_Gumshoe_X_InterrogateHat_C": ("HatTravelDelay",),
    "Projectile_Paprika_E_RedirectPull_C": ("InitialFuseTimer", "RedirectFuseTimer"),
    "Projectile_Paprika_E_RedirectPull_Underhand_C": ("InitialFuseTimer", "RedirectFuseTimer"),
    "Pawn_Clay_E_Boomba_C": ("PostSeekSelfDestructTimer",),
    "GameObject_Mage_X_TidalWave_C": ("ReactivationTimer",),
    "GameObject_Sprinter_Q_ElectricSphere_C": ("SyncedTimer",),
    "Projectile_Breach_Q_ThroughWalls_Flash_C": ("SyncedTimer",),
    "Projectile_Stealth_Q_BounceFlash_C": ("SyncedTimer",),
    "GameObject_Paprika_4_PullBlast_C": ("SyncedTimerInitial",),
    "GameObject_CableJamRoot_C": ("SyncedTimer_ActivateWalls",),
    "Patch_Pandemic_X_Circular_C": ("SyncedTimer_Contract", "SyncedTimer_Expand"),
    "Patch_Cable_4_NetToss_C": ("SyncedTimer_ExpireCanCatch", "SyncedTimer_WaitTimeBeforeCatch"),
    "Patch_NetToss_C": ("SyncedTimer_ExpireCanCatch", "SyncedTimer_WaitTimeBeforeCatch"),
    "GameObject_FishingHook_CageSphere_C": ("SyncedTimer_FullTimerForSpline",),
    "Actor_FishingHook_C": ("SyncedTimer_LollipopHookTime", "SyncedTimer_StartHook"),
    "GameObject_Sprinter_4_Tunnel_C": ("SyncedTimer_WallActivate",),
    "GameObject_Nox_Wall_C": ("WallSpawnSyncedTimerComp",),
    "GameObject_Smonk_Q_DecayExplosion_C": ("WindupTimer",),
    "Pawn_Cashew_4_Spider_LockOn_C": ("WindupTimer",),
}


class Timer(NamedTuple):
    """One component command. Expiry uses the movement clock, duration is a length."""
    at: Position
    component: str
    kind: str
    seconds: float | None
    alias: bool


class Setting(NamedTuple):
    expiry: Timer
    duration: Timer | None
    # A stop and a new expiry are distinct later commands. An actor close
    # without either supplies no inferred timer endpoint.
    next_command: Timer | None


class SmokeProgram(NamedTuple):
    """Explicit opening settings. Only the Rift decoy omits the telegraph."""
    lifetime: Lifetime
    expand: Setting
    active: Setting
    telegraph: Setting | None
    contract: Setting
    destroy: Setting


def _named_timer(row, component, schema):
    path = sig.TIMER + sig.CNC
    if schema.checkpoint_slots.get(path, {3}) != {3}:
        raise WireError("timer_slots")
    h = row["handle"]
    if not (h == 0 or h == 1 and component in ("SyncedTimer_Expand", "SyncedTimer_Contract")):
        raise WireError("timer_receiver")
    f = (sig.EXPIRE, sig.DURATION)[h]
    _, name, crc = f.fields[0]
    schema.require(path, h, f.name, f.checksum)
    schema.require(f.path, 0, name, crc)
    if (row["field_name"] != f.name + "." + name or row["compatible_checksum"] != crc):
        raise WireError("timer_parameter")
    recovered_rpcs.check_field(row, "value_f64", "timer_projection")
    value = scalar(row, "<f", "value_f64")
    if value <= 0:
        raise WireError("timer_seconds")
    return h, value


def envelope(row, component, schema):
    """Require a complete ClassNetCache alias and exact declared arguments."""
    if (row["field_name"] != sig.UNRESOLVED or row["handle"] != 0xFFFFFFFF
            or row["group_path"] != component or row["compatible_checksum"] is not None):
        raise WireError("phase_envelope")
    recovered_rpcs.check_field(row, None, "phase_alias_projection")
    decoded = recovered_rpcs.decode(component, row["raw_bits"], row["bit_count"], schema, {})
    parameters = decoded["parameters"]
    return decoded["function_handle"], parameters[0]["value"] if parameters else None


def timer(row, at, path, component, schema):
    """Use only after validating the live subobject and its actor outer."""
    cls = path.rsplit(".", 1)[-1]
    if path not in ABILITY_CLASSES or component not in TIMER_RECEIVERS.get(cls, ()):
        raise WireError("timer_receiver")
    alias = row["group_path"] != sig.TIMER + sig.CNC
    if alias:
        if component not in sig.TIMERS:
            raise WireError("timer_alias")
        slot, value = envelope(row, component, schema)
        width = (67, 66 if value is not None else 18, 10)[slot]
        if row["bit_count"] != width:
            raise WireError("timer_width")
        if slot == 1 and value is None and cls not in (
                "GameObject_Wushu_4_SmokeZone_C", "GameObject_Rift_E_SmokeZone_C", "GameObject_Rift_E_SmokeZone_Fake_C"):
            raise WireError("missing_duration")
    else:
        if component in sig.TIMERS:
            raise WireError("named_timer")
        slot, value = _named_timer(row, component, schema)
    kind = ("expiry", "duration" if value is not None else "omitted_duration", "stop")[slot]
    return Timer(at, component, kind, value, alias)


def settings(commands, refused):
    """Pair a duration once. Any rejected command breaks continuity."""
    pending, active, result = {}, {}, []
    for at, command in sorted([(t.at, t) for t in commands] + [(p, None) for p in refused],
                              key=lambda item: item[0].row):
        key = at.actor, at.component
        if command is None:
            active.pop(key, None)
            pending.pop(key, None)
        elif command.kind in ("duration", "omitted_duration"):
            pending[key] = command
        else:
            if key in active:
                i = active.pop(key)
                result[i] = result[i]._replace(next_command=command)
            duration = pending.pop(key, None)
            if command.kind == "expiry":
                active[key] = len(result)
                result.append(Setting(command, duration, None))
    return tuple(result)


def smoke_programs(actors, settings, refused):
    """Initial schedule only. Additional commands stay in the independent setting history."""
    groups = defaultdict(lambda: defaultdict(list))
    for item in settings:
        at = item.expiry.at
        opened = actors.opens[at.actor]
        if at.time_ms == opened["time_ms"] and item.expiry.component in SMOKE_TIMERS:
            groups[at.actor][item.expiry.component].append(item)
    for pos in refused:
        if pos.actor in groups and pos.time_ms == actors.opens[pos.actor]["time_ms"]:
            del groups[pos.actor]
    for actor, by_role in groups.items():
        lifetime = Lifetime.read(actors, actor)
        roles = TIMER_RECEIVERS[lifetime.path.rsplit(".", 1)[-1]]
        if any(len(by_role[role]) != 1 for role in roles):
            continue
        ordered = [by_role[role][0] for role in roles]
        if len({v.expiry.at.component for v in ordered}) != len(ordered):
            continue
        if any(not v.duration or v.duration.at.time_ms != v.expiry.at.time_ms for v in ordered):
            continue
        if "EndTelegraph" not in roles:
            ordered.insert(2, None)
        yield SmokeProgram(lifetime, *ordered)
