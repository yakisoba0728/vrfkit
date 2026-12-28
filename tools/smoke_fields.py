"""Main-stream state machines, poses, projectiles and smoke zones.

A body, its ability and its projectile have different actor channels. The
two state machines are components of the item. Each reference is scoped to
its own actor or component before it can participate in a comparison.
"""
from __future__ import annotations

from ability_resources import MAGE, WRAITH
from atomic_io import strict_json_loads
from combat_reports import _typed
from continuous_values import scalar, small
from effect_links import REFERENCES, actor_ref, witness
from export_scan import character_asset, release_builds
from inventory_slots import row_reference
from reload_evidence import CURRENT, MACHINE, STATE_MACHINE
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


def opening_state(row, roster) -> int:
    """Return the measured opening code. No end or opacity follows from this field."""
    path = row["group_path"]
    opened = roster.actors.on_channel(row)
    if (roster.build not in OPENING_BUILDS or not field_scope(row, None) or not same_coordinates(row, row)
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
