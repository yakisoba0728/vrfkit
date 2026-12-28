"""Strict main-stream readers for interaction users and reciprocal targets.

CurrentUsingComponent identifies a Usable object. The reference in that
object's AuthUsingCharacters array points back to the InteractableUser
component, whose outer is the character. All three NetGUIDs are distinct.
"""
from __future__ import annotations

from functools import cache
import math
import struct
from types import MappingProxyType

from export_scan import SAMPLED_12_10_TO_13_00, is_u32
from inventory_slots import BUILDS, reference
from wire_bits import (GROUP_COORDINATES as ID, Bits, InputError, WireError, check_typed_column, parse_array,
                       same_number)

USER = "/Script/ShooterGame.InteractableUserComponent"
USABLE = "/Script/ShooterGame.UsableComponent"
AUTH = "AuthUsingCharacters"
CHILD = AUTH + "[0].User"
TIME = "ReplayLastTransformUpdateTimeStamp"
SPAWN = "SpawnedCharacter"
POINTS = ("NumUltimatePoints", "TotalAcquiredUltimatePoints")
ACTIVE = "bUltimateActive"
NO_HOLDS = set(SAMPLED_12_10_TO_13_00)
START = (2, 3, 4, 5, 6, 7, 8)
SPARSE_START = (2, 4, 5, 6, 7, 8)
REWRITE = (4, 5, 7)
CHANGES = ((4,), (3, 4))
RESET = -float.fromhex("0x1.fffffep+127")
USER_FIELDS = {
    2: ("CurrentUsingComponent", 2976205367, "ref"),
    3: ("UseFinishType", 985368745, "finish"),
    4: ("ChangeId", 3631242266, "int"),
    5: ("CurrentUsingStartTime", 2319860043, "float"),
    6: ("Character", 1771532671, "ref"),
    7: ("NetTimestamp", 1526373506, "float"),
    8: ("RespawnNumber", 1804051860, "int"),
}


def _identity(row, declared, handle, name, checksum):
    if (not is_u32(row["handle"]) or not is_u32(row["compatible_checksum"])
            or row["handle"] != handle or row["field_name"] != name
            or row["compatible_checksum"] != checksum
            or declared.get(row["group_path"], {}).get(handle) != (name, checksum)):
        raise WireError("field_identity")


def _scalar(row, kind):
    raw, width = row["raw_bits"], row["bit_count"]
    column = "value_f64" if kind == "float" else "value_i64"
    check_typed_column(row, column, "typed_disagreement")
    if kind == "ref":
        return reference(raw, width, row["value_i64"])
    bits = Bits(raw, width)
    if kind == "finish":
        if width != 2 or raw[0] > 2:
            raise WireError("finish_value")
        value = bits.read(2)
    elif width != 32:
        raise WireError("scalar_width")
    elif kind == "int":
        value = bits.i32()
    else:
        value, = struct.unpack("<f", raw)
        if not math.isfinite(value):
            raise WireError("nonfinite_clock")
    typed = row[column]
    if typed is not None and not same_number(value, typed):
        raise WireError("typed_disagreement")
    return value


def _component(row, guids, group, build):
    changes_only = group == USER and build == "++Ares-Core+release-13.00"
    if build not in BUILDS or (build in NO_HOLDS and not changes_only):
        raise WireError("unvalidated_build")
    a, o = row["actor_net_guid"], row["object_net_guid"]
    path = "Usable" if group == USABLE else "InteractableUser"
    if (not is_u32(a) or not a or not is_u32(o) or not o or row["group_path"] != group
            or guids.get(o) != (path, a)):
        raise WireError("component_identity")


def _packet(rows, guids, group, build):
    start, first = rows[0]
    _component(first, guids, group, build)
    for expected, (ordinal, row) in enumerate(rows, start):
        if (expected != ordinal or any(first[k] != row[k] for k in ID)
                or not all(map(is_u32, (row[k] for k in ID[:-1])))):
            raise WireError("packet_coordinates")


def user_values(rows, declared, guids, build):
    """One contiguous update. Omitted members stay absent."""
    _packet(rows, guids, USER, build)
    actor = rows[0][1]["actor_net_guid"]
    handles = tuple(row["handle"] for _, row in rows)
    if build in NO_HOLDS and handles not in CHANGES:
        raise WireError("unvalidated_build")
    if handles not in (START, SPARSE_START, REWRITE, *CHANGES):
        raise WireError("user_members")
    values = {}
    for _, row in rows:
        h = row["handle"]
        name, checksum, kind = USER_FIELDS[h]
        _identity(row, declared, h, name, checksum)
        values[name] = _scalar(row, kind)
    if values["ChangeId"] <= 0:
        raise WireError("change_id")
    if handles in CHANGES:
        return values
    if handles == REWRITE:
        if values["NetTimestamp"] < 0 or values["CurrentUsingStartTime"] < 0:
            raise WireError("rewrite_clock")
        return values
    component = values["CurrentUsingComponent"]
    finish = values.get("UseFinishType")
    if component:
        path, outer = guids.get(component, (None, None))
        if path != "Usable" or not outer or outer == actor:
            raise WireError("target_identity")
        if (finish not in (None, 0) or values["Character"] != actor or values["RespawnNumber"] < 0
                or values["NetTimestamp"] < 0 or values["CurrentUsingStartTime"] < 0):
            raise WireError("start_values")
    elif (finish not in (1, 2) or values["Character"] or values["RespawnNumber"] != -1
          or values["NetTimestamp"] != RESET or values["CurrentUsingStartTime"] != -1):
        raise WireError("clear_values")
    return values


def target_user(rows, declared, guids, build):
    """Check the exact array and its separately exported overlapping child."""
    _packet(rows, guids, USABLE, build)
    parent = rows[-1][1]
    _identity(parent, declared, 5, AUTH, 2354322982)
    check_typed_column(parent, None, "typed_disagreement")
    w = parent["bit_count"]
    try:
        size, count, leaves = parse_array(parent["raw_bits"], w, {6})
    except InputError as error:
        raise WireError("auth_array") from error
    if not size and w == 16 and len(rows) == 1:
        return 0
    if (size, count, len(leaves), len(rows)) != (1, 1, 1, 2):
        raise WireError("auth_shape")
    _, _, width, payload = leaves[0]
    child = rows[0][1]
    if (w != 48 + width or declared[USABLE].get(6) != ("User", 467255569)
            or child["field_name"] != CHILD or not is_u32(child["handle"]) or child["handle"] != 6
            or child["compatible_checksum"] is not None or child["bit_count"] != width
            or child["raw_bits"] != payload):
        raise WireError("auth_child")
    user = _scalar(child, "ref")
    path, actor = guids.get(user, (None, None))
    if not user or path != "InteractableUser" or not actor:
        raise WireError("auth_user")
    return user


def progress(row, declared, guids, build):
    _component(row, guids, USABLE, build)
    _identity(row, declared, 4, "HighestProgress", 3565224348)
    value = _scalar(row, "float")
    if value < 0:
        raise WireError("negative_progress")
    return value


def transform_time(row, declared, actors):
    _identity(row, declared, 26, TIME, 1381193882)
    if row["object_net_guid"] is not None or actors.get(row["actor_net_guid"]) != row["group_path"]:
        raise WireError("clock_actor")
    return _scalar(row, "float")


@cache
def state_routes(build):
    """The pawn, ultimate flag and balances move together across both layout changes."""
    if build not in BUILDS:
        raise WireError("state_identity")
    branch = build.removeprefix("++Ares-Core+release-")
    base = 210 if branch <= "11.10" else 195 if branch <= "12.05" else 198
    return MappingProxyType({
        SPAWN: (base, 1413303948),
        ACTIVE: (base + 2, 451234599),
        POINTS[0]: (base + 3, 3828482062),
        POINTS[1]: (base + 4, 256783480),
    })


def state_value(row, declared, build):
    if row["object_net_guid"] is not None:
        raise WireError("state_identity")
    name = row["field_name"]
    routes = state_routes(build)
    if name != SPAWN and name not in POINTS:
        raise WireError("state_identity")
    handle, checksum = routes[name]
    _identity(row, declared, handle, name, checksum)
    return _scalar(row, "ref" if name == SPAWN else "int")
