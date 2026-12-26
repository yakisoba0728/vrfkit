"""Slow-field update and footstep evidence from separate RPCs.

The patch reference is explicit in ObjectValues. Movement and update timing
can corroborate it but never pick an actor when the reference is missing.
"""
from __future__ import annotations

import math

import cellular_grid as cg
import cellular_neighbors as cn
import continuous_effects as effects
import continuous_values as values
from inventory_slots import BUILDS, reference
from wire_bits import WireError, check_typed_column

PULSE = "CallPlayerMovingInSlowField"
ARG = ("PlayerMovingInSlowField", 2424469202)
SHOT = "MulticastPlayOneShotEffect"
CONTAINER = SHOT + ".EffectContainer"
FOOT = "FXC_Thorne_4_SlowFieldFootsteps_Production_C"
PACKAGE = "/Game/Characters/Thorne/S0/Ability_4/FXC_Thorne_4_SlowFieldFootsteps_Production"
SLOTS = {k: effects.BEFORE[k] for k in (0, 1, 10, 22, 23, 24)}
SLOTS.update({27: effects.AFTER[31], 28: effects.AFTER[32]})
PROJECTIONS = {
    "EffectContainer": "value_i64", "WaitOnReplicationActor": "value_i64",
    "AllianceFilter": "value_i64", "StartMovementTime": "value_f64",
    "ObjectValues": "value_str", "249": "value_str", "Translation": "value_str", "Scale3D": "value_str",
}
# These pawns also carry the exact footstep container and patch reference.
# movement.parquet can contain their own NetGUID as character_net_guid.
PAWNS = frozenset(
    f"/Game/Characters/{owner}/S0/Ability_{slot}/{name}.{name}_C"
    for owner, slot, name in (
        ("Clay", "E", "Pawn_Clay_E_Boomba"),
        ("BountyHunter", "4", "Pawn_BountyHunter_4_WolfHound"),
        ("Stealth", "E", "Pawn_Stealth_E_TeleporterMoving_FakeTP"),
        ("Stealth", "4", "Pawn_Stealth_4_Decoy_V2"),
        ("AggroBot", "Q", "Pawn_Aggrobot_SeekerNade"),
        ("AggroBot", "X", "Pawn_Aggrobot_RollyPolly"),
        ("Hunter", "E/Drone", "Pawn_Hunter_E_Drone"),
        ("Guide", "Q", "Pawn_Guide_Q_PossessableScout"),
        ("Guide", "X", "Pawn_Guide_X_Pack"),
        ("Cashew", "4", "Pawn_Cashew_4_Spider_LockOn"),
    )
)


def pulse(row, build, declared, actors):
    """Return true for the transmitted bit or None for the empty argument list."""
    cg.route(build, row, actors, declared, PULSE, {cg.THORNE: 0}, 3422081457)
    args = declared.get(cg.THORNE + ":" + PULSE)
    typed = row["value_bool"]
    if ((typed is not None and typed is not True)
            or any(row[k] is not None for k in ("value_i64", "value_f64", "value_str"))):
        raise WireError("cellular_pulse_overlay")
    name, ck = row["field_name"], row["compatible_checksum"]
    if type(row["bit_count"]) is not int:
        raise WireError("cellular_pulse_body")
    pair = row["bit_count"], row["raw_bits"]
    if name == PULSE and ck is None and pair == (9, b"\0\0") and args in (None, {0: ARG}):
        if typed:
            raise WireError("cellular_pulse_overlay")
        return None
    if name == PULSE + "." + ARG[0] and ck == ARG[1] and pair == (1, b"\1") and args == {0: ARG}:
        return True
    raise WireError("cellular_pulse_body")


def footstep(rows, build, declared, actors, registry):
    """Read one complete call in the scope of the footstep asset."""
    if not rows or build not in BUILDS or build.removeprefix(cg.PREFIX) not in cg.VERSIONS[cg.THORNE]:
        raise WireError("cellular_footstep_scope")
    first = rows[0][1]
    if not effects.same_coordinates(first, first):
        raise WireError("cellular_footstep_actor")
    actor, obj = first["actor_net_guid"], first["object_net_guid"]
    opened = actors.at(actor, first)
    path = opened["class_path"] if opened else ""
    character = path.startswith("/Game/Characters/") and path.endswith("_PC_C")
    if (first["group_path"] != effects.CNC or first["handle"] != 1
            or declared.get(effects.CNC, {}).get(1) != (SHOT, 1392462116)
            or not opened or opened["channel_index"] != first["channel_index"]
            or not (character or path in PAWNS)
            or not obj or obj & 1 or registry.get(obj) != ("EffectManager", actor)):
        raise WireError("cellular_footstep_actor")
    sig = effects.signature(SHOT, SLOTS, declared.get(effects.BASE + ":" + SHOT, {}))
    fields = effects.parameters(rows, sig, PROJECTIONS.keys())
    for name, column in PROJECTIONS.items():
        check_typed_column(fields[name], column, "cellular_footstep_overlay")
    container = effects.container(registry, fields["EffectContainer"])
    if container["container_path"] != FOOT or container["container_package"] != PACKAGE:
        raise WireError("cellular_footstep_container")
    wait = fields["WaitOnReplicationActor"]
    if reference(wait["raw_bits"], wait["bit_count"], wait["value_i64"]) != 0:
        raise WireError("cellular_footstep_wait")
    obj = fields["ObjectValues"]
    pairs = values.pairs("ObjectValues", obj["raw_bits"], obj["bit_count"], obj["value_str"], head=11, limit=1)
    tag, patch = pairs[0]
    owner = actors.at(patch, first)
    if (declared.get(effects.TAGS, {}).get(tag) != ("FXC.EffectContext", 0)
            or not owner or owner["class_path"] != cg.THORNE):
        raise WireError("cellular_footstep_context")
    rotation, translation, scale = (values.transform(fields[k]) for k in ("249", "Translation", "Scale3D"))
    if rotation != cg.ZERO or translation != cg.ZERO or scale != (1., 1., 1.):
        raise WireError("cellular_footstep_transform")
    alliance = values.small(fields["AllianceFilter"], 3, "value_i64")
    clock = values.scalar(fields["StartMovementTime"], "<f", "value_f64")
    if alliance != 3 or clock < 0 or not (clock * 128).is_integer():
        raise WireError("cellular_footstep_values")
    return {**container, "context_tag": tag, "patch_net_guid": patch, "recipient_net_guid": actor,
            "recipient_class": path, "is_character": character,
            "wait_on_actor_net_guid": 0, "transform": {"249": rotation, "Translation": translation, "Scale3D": scale},
            "start_movement_time": clock, "movement_tick": int(clock * 128), "alliance_filter": alliance}


def compare(step, row, movement, grid):
    """Keep both packet neighbors, including clock or geometry disagreements."""
    bracket = movement.bracket(step["recipient_net_guid"], row)
    if not bracket:
        return None

    def sample(q):
        return {**q, "clock_difference": q["timestamp"] - step["movement_tick"],
                "speed_xy": math.hypot(q["vel_x"], q["vel_y"]),
                "square": cn.square(grid, q) if grid else None}

    before, after = bracket
    return {"previous": sample(before), "next": sample(after),
            "landing_transition": before["vel_z"] < -100 and abs(after["vel_z"]) < 10}
