"""Measured FullBendPop component and array layouts.

The array parent and the three Blueprint leaves carry independent checksums.
A position window is a complete list. Do not carry members across casts or
interpret a missing position update as an empty list.
"""
from __future__ import annotations

import math
import re
import struct

from check_checksum_types import chain_checksum, implied_parent
from check_paprika_movement import PICKUP, PROXY, ROOT
from effect_links import REFERENCES
from inventory_slots import reference
from validate_type_evidence import decode_exact, exported_value
from wire_bits import ExactBits, WireError, check_typed_column, same_coordinates, valid_window

ABILITY = ROOT + "X/Ability_Paprika_X_FullBendPop.Ability_Paprika_X_FullBendPop_C"
ZONE = ROOT + "X/GameObject_Paprika_X_LevitateZone.GameObject_Paprika_X_LevitateZone_C"
MANAGER = ROOT + "X/GameObject_Paprika_X_ForceProxyManager.GameObject_Paprika_X_ForceProxyManager_C"
PROJECTILE = ROOT + "X/Projectile_Paprika_X_FullBendPop.Projectile_Paprika_X_FullBendPop_C"
CNC = PROJECTILE + "_ClassNetCache"
CAST_CNC = ABILITY + "_ClassNetCache"
SET_STOP = "SetProjectileStopped"
EXPLICIT_STOP = SET_STOP + ".ProjectileStopped"
SIGNATURE = ABILITY + ":" + SET_STOP
PAWN = "/Game/Characters/Paprika/Paprika_PC.Paprika_PC_C"
AIR = "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C"
BUILDS = {f"++Ares-Core+release-{v}" for v in ("13.09", "13.10", "13.11", "china-13.11")}
PLAYERS = "PlayerLevitatePositions"
POOL = "Proxies"
MOTION = "ReplicatedMovement"
STOP = "MulticastStopProjectile"
MOTION_FIELD = (10, 2749104612)
MEMBERS = {
    MANAGER: {POOL: (14, 3196290948)},
    PROXY: {"Owner": REFERENCES["Owner"], MOTION: MOTION_FIELD},
    ZONE: {**REFERENCES, PLAYERS: (15, 2706379034)},
    PROJECTILE: {**REFERENCES, MOTION: MOTION_FIELD},
    ABILITY: {**REFERENCES, "CreatedByCharacter": (58, 2035145197),
              "ProjectileThrown": (61, 1709054407), "ProjectileStopped": (60, 3683495701)},
    CNC: {STOP: (3, 3372807587)},
    CAST_CNC: {SET_STOP: (1, 180298000), EXPLICIT_STOP: (1, 3683495701)},
    PICKUP: {"MyEquippable": (15, 1963593980), "AttachParent": (4, 3846863854),
             "AttachComponent": (9, 924082277)},
    AIR: {"MyEquippable_0": (16, 3821026743)},
}
FLAGS = frozenset(("ProjectileThrown", "ProjectileStopped", EXPLICIT_STOP))
PROJECTIONS = {PLAYERS: None, POOL: None, STOP: None, SET_STOP: None, MOTION: "value_str",
               **dict.fromkeys(FLAGS, "value_bool")}
# Only the manager list and its reverse Owner writes were measured in snapshots.
SNAPSHOT = {(MANAGER, POOL), (PROXY, "Owner")}
SUPPORT = {AIR, PICKUP}
LEAVES = {
    16: ("Player_7", 1627709180, "AActor*"),
    17: ("PlayerStartLocation_2", 1653133176, "FVector"),
    18: ("FloorLocation_4", 824292044, "FVector"),
}


def _elements(raw, width, counts, handles):
    bits = ExactBits(raw, width)
    count = bits.packed()
    if count not in counts:
        raise WireError("array_count")
    seen = set()
    for i in range(count):
        if bits.packed() != i + 1:
            raise WireError("array_index")
        values = []
        for h in handles:
            if bits.packed() != h + 1:
                raise WireError("array_member")
            item = bits.take(bits.packed())
            if h in (15, 16):
                value = item.packed()
                if not value or value % 2 or value in seen:
                    raise WireError("array_reference")
                seen.add(value)
            else:
                value = struct.unpack("<ddd", item.take_bytes(192))
                if not all(math.isfinite(x) for x in value):
                    raise WireError("position_nonfinite")
            item.finish()
            values.append(value)
        if bits.packed():
            raise WireError("element_terminator")
        yield values
    if bits.packed():
        raise WireError("array_terminator")
    bits.finish()


def proxies(raw, width):
    return [ref for ref, in _elements(raw, width, (20,), (15,))]


def positions(raw, width):
    result = []
    for i, (guid, start, floor) in enumerate(_elements(raw, width, range(1, 6), (16, 17, 18))):
        if start[:2] != floor[:2] or start[2] < floor[2]:
            raise WireError("floor_geometry")
        result.append({"index": i, "character_net_guid": guid, "player_start": start, "floor": floor})
    return result


def _members(declared, group):
    if group == MANAGER:
        checksum = chain_checksum([(POOL, "TArray"), (POOL, "AActor_Paprika_X_ForceModuleProxy_C*")])
        if declared.get(15) != (POOL, checksum):
            raise WireError("proxy_declaration")
    else:
        for h, (prefix, checksum, cpp_type) in LEAVES.items():
            name, crc = declared.get(h, (None, None))
            if (not name or not re.fullmatch(prefix + r"_[A-F0-9]{32}", name) or crc != checksum
                    or implied_parent(crc, name, cpp_type) != 2744927690):
                raise WireError("position_declaration")


def decode(row, build, declarations):
    """Read one selected field. The caller checks the actor and snapshot."""
    group, name = row["group_path"], row["field_name"]
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    if "checkpoint_index" in row and (group, name) not in SNAPSHOT:
        raise WireError("unvalidated_snapshot")
    if declarations is None:
        raise WireError("missing_or_conflicting_schema")
    expected = MEMBERS.get(group, {}).get(name)
    if (not expected or not same_coordinates(row, row) or row["object_net_guid"] is not None
            or not row["actor_net_guid"] or row["actor_net_guid"] & 1):
        raise WireError("actor_field")
    h, checksum = expected
    declared = declarations.members.get(group, {})
    if group == CAST_CNC:
        if (declared.get(h) != (SET_STOP, MEMBERS[CAST_CNC][SET_STOP][1])
                or declarations.members.get(SIGNATURE, {}).get(0) != ("ProjectileStopped", 3683495701)):
            raise WireError("stop_declaration")
    elif declared.get(h) != (name, checksum):
        raise WireError("field_declaration")
    if name in (SET_STOP, STOP):
        checksum = None
    if (row["handle"], row["compatible_checksum"]) != (h, checksum):
        raise WireError("field_identity")
    check_typed_column(row, PROJECTIONS.get(name, "value_i64"), "levitation_projection")
    raw, width = row["raw_bits"], row["bit_count"]
    if name in (PLAYERS, POOL):
        _members(declared, group)
        return positions(raw, width) if name == PLAYERS else proxies(raw, width)
    if name == STOP:
        if type(width) is not int or width != 0 or raw not in (None, b""):
            raise WireError("stop_payload")
        return True
    if name == SET_STOP:
        # A clear RepLayout checksum bit and the packed zero terminator.
        # No argument was sent. This does not assign a Boolean default.
        if not valid_window(raw, width, 9) or raw != b"\0\0":
            raise WireError("stop_omission")
        return {"parameter_present": False}
    if name in FLAGS:
        if not valid_window(raw, width, 1) or raw not in (b"\0", b"\1"):
            raise WireError("projectile_flag")
        value = bool(raw[0])
        if name == EXPLICIT_STOP and not value:
            raise WireError("unobserved_explicit_stop")
        if row["value_bool"] is not None and row["value_bool"] != value:
            raise WireError("flag_disagreement")
        return value
    if name == MOTION:
        typ = "RepMovementShort" if group == PROXY else "RepMovementByte"
        try:
            movement = decode_exact(raw, width, typ)
        except ValueError as error:
            raise WireError("movement_window") from error
        location = movement["location"]
        if not location.get("scaled"):
            raise WireError("movement_location")
        movement["location"] = location["packed"]
        if row["value_str"] is not None and exported_value(row, typ) != movement:
            raise WireError("movement_disagreement")
        return movement
    return reference(raw, width, row["value_i64"])
