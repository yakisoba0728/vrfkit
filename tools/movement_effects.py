"""Decode the locational controller calls that carry character and pawn sounds.

Effect tag indices come from this replay. In particular the owner of the
RPC is a replay controller. The emitter is identified in ObjectValues.
"""
from __future__ import annotations

from functools import lru_cache, partial
import math
import struct

from atomic_io import strict_json_loads
from inventory_slots import BUILDS, reference
from wire_bits import (InputError, WireError, check_effect_pairs, check_typed_column, parse_array,
                       require_vector_double, valid_window)

BASE = "/Script/ShooterGame.LocationalEffectManagerComponent"
CNC = BASE + "_ClassNetCache"
CALL = "ClientPlayOneShotEffectAtLocation"
ARGS = BASE + ":" + CALL
TAGS = "NetworkGameplayTagNodeIndex"
HEAD = CALL + ".EffectContainer"
PARAMETERS = (0, 1, 2, 10, 22, 23, 24)
MEMBERS = {
    0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500),
    2: ("FloatValues", 1776347100), 3: ("58", 2145146086), 4: ("Float", 3654548506),
    10: ("ObjectValues", 2603685570), 11: ("58", 1012937640), 12: ("100", 2873024973),
    22: ("248", 598402184), 23: ("249", 2526428638), 24: ("StartMovementTime", 2613419017),
}
PARAMETER_FIELDS = tuple((CALL + "." + MEMBERS[h][0], MEMBERS[h][1]) for h in PARAMETERS)
PROJECTIONS = ("value_i64", "value_i64", "value_str", "value_str", "value_str", "value_str", "value_f64")
JANUS = frozenset("++Ares-Core+release-" + v for v in (
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02",
    "12.03", "12.04", "12.05", "12.06"))
NO_WRAPPER = frozenset(b for b in JANUS if b.startswith("++Ares-Core+release-11."))
CORE = "/Game/Characters/_Core/"
CONTAINERS = {
    "FXC_Footstep_C": ("footstep", CORE + "FXC_Footstep"),
    "FXC_JumpLaunch_C": ("jump_launch", CORE + "FXC_JumpLaunch"),
    "FXC_JumpLand_C": ("jump_land", CORE + "FXC_JumpLand"),
    "FXC_Aggrobot_X_RollyPolly_Jump_C": (
        "rolly_polly_jump", "/Game/Characters/AggroBot/S0/Ability_X/FXC_Aggrobot_X_RollyPolly_Jump"),
}
DECOY = "/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2.Pawn_Stealth_4_Decoy_V2_C"
ALLY_ONLY = "FootstepsStealthTheme_AlllyOnly"
WRAPPED = ("WrappedNoiseEventData", "Default__FootstepsComponent", "/Script/ShooterGame")


def _ref(row):
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def _check_text(row, prefix, exact, fmt):
    text = row["value_str"]
    if text is None:
        return
    try:
        if not text.startswith(prefix + "(") or not text.endswith(")"):
            raise ValueError
        numbers = map(float, text[len(prefix) + 1:-1].split(","))
        if struct.pack(fmt, *numbers) != struct.pack(fmt, *exact):
            raise ValueError
    except (OverflowError, ValueError, struct.error) as error:
        raise WireError("effect_text") from error


def _position(row):
    point = require_vector_double(row["raw_bits"], row["bit_count"],
                                  "effect_position_width", "effect_position")
    _check_text(row, "", point, "<ddd")
    return point


def _yaw(row):
    raw, n = row["raw_bits"], row["bit_count"]
    if not valid_window(raw, n):
        raise WireError("effect_rotation")
    if n == 3 and raw == b"\x00":
        yaw = 0.
    elif n == 19:
        # Only the yaw presence bit was set. Check both the roll bit
        # and storage padding above the 16-bit axis.
        word = int.from_bytes(raw, "little")
        if word & 3 != 2 or not 0 < word >> 2 <= 65535:
            raise WireError("effect_rotation")
        yaw = (word >> 2) * (360. / 65536)
    else:
        raise WireError("effect_rotation")
    _check_text(row, "rot", (0., yaw, 0.), "<fff")
    return yaw


def _check_array(text, pairs):
    if text is None:
        return
    try:
        check_effect_pairs(strict_json_loads(text, preserve_negative_zero=True), pairs)
    except (ValueError, OverflowError, RecursionError, struct.error) as error:
        raise WireError("effect_array_text") from error


def _array(tags, handle, raw, width, text):
    """Each array has a distinct pair of nested handles in this function."""
    if width is None or width > 512:
        raise WireError("effect_array_width")
    try:
        size, n, leaves = parse_array(raw, width, {handle, handle + 1})
    except InputError as error:
        raise WireError("effect_array") from error
    # All observed headers are one-byte IntPacked. Each element has
    # exactly one tag and value, with no implicit or sparse elements.
    if (not 1 <= size <= 4 or n != size or len(leaves) != 2 * n
            or width != 16 + 16 * n + sum(16 + w for _, _, w, _ in leaves)):
        raise WireError("effect_array_framing")
    pairs, values = [], {}
    for i in range(n):
        a, b = leaves[2 * i:2 * i + 2]
        if (a[:2], b[:2]) != ((i, handle), (i, handle + 1)):
            raise WireError("effect_leaf_order")
        tag = reference(a[3], a[2])
        if tag == 65535 and handle == 11 and tag not in tags:
            name = "noise"
        else:
            name, checksum = tags.get(tag, ("", None))
            if checksum != 0 or not name.startswith("FXC."):
                raise WireError("effect_tag")
            name = name[4:]
        if name in values:
            raise WireError("effect_tag_duplicate")
        if handle == 3:
            if b[2] != 32:
                raise WireError("effect_float_width")
            value, = struct.unpack("<f", b[3])
            if not math.isfinite(value):
                raise WireError("effect_float")
        else:
            value = reference(b[3], b[2])
        values[name] = value
        pairs.append((tag, value))
    _check_array(text, pairs)
    return values


class Decoder:
    def __init__(self, build, declarations, registry, actors):
        self.build, self.registry, self.actors = build, registry, actors
        self.declared = (declarations.get(CNC, {}).get(2) == (CALL, 4095028357)
                         and declarations.get(ARGS) == MEMBERS)
        # Most steps repeat both arrays verbatim. Share only exact
        # windows and renderings within one replay's own tag table.
        self.tags = dict(declarations.get(TAGS, {}))
        self._arrays = lru_cache(maxsize=4096)(partial(_array, self.tags))
        base = "BaseJanusController" if build in JANUS else "BaseReplayController"
        self.controller = f"{CORE}{base}.{base}_C"

    def _identity(self, rows):
        if self.build not in BUILDS or not self.declared:
            raise WireError("effect_declaration")
        if len(rows) != len(PARAMETERS):
            raise WireError("effect_parameters")
        start, first = rows[0]
        for k, ((ordinal, row), (name, checksum)) in enumerate(zip(rows, PARAMETER_FIELDS)):
            if (ordinal != start + k
                    or first["actor_net_guid"] != row["actor_net_guid"]
                    or first["object_net_guid"] != row["object_net_guid"]
                    or first["channel_index"] != row["channel_index"]
                    or first["packet_id"] != row["packet_id"]
                    or first["time_ms"] != row["time_ms"]
                    or row["group_path"] != CNC or row["handle"] != 2
                    or row["field_name"] != name or row["compatible_checksum"] != checksum):
                raise WireError("effect_member")
            check_typed_column(row, PROJECTIONS[k], "effect_projection")
        actor = first["actor_net_guid"]
        opened = self.actors.at(actor, first)
        if (not opened or opened["channel_index"] != first["channel_index"]
                or opened["class_path"] != self.controller
                or self.registry.get(first["object_net_guid"]) != ("LocationalEffectManager", actor)):
            raise WireError("effect_controller")
        return opened["physical_row_ordinal"]

    def _container(self, guid):
        name, package = self.registry.get(guid, (None, None))
        kind, expected = CONTAINERS.get(name, (None, None))
        if (not guid & 1 or not kind or not package or not package & 1
                or self.registry.get(package) != (expected, None)):
            raise WireError("effect_container")
        return name, kind

    def _emitter(self, row, refs):
        required = ("EffectContext", "Component")
        optional = tuple(k for k in ("Equippable", "noise") if k in refs)
        if tuple(refs) != required + optional:
            raise WireError("effect_object_layout")
        actor, component = refs["EffectContext"], refs["Component"]
        opened = self.actors.at(actor, row)
        name, owner = self.registry.get(component, (None, None))
        if not opened or not component or component & 1 or owner != actor:
            raise WireError("effect_emitter")
        path = opened["class_path"]
        if name != "Footsteps" and (path != DECOY or name != ALLY_ONLY):
            raise WireError("effect_component")
        kind = "character" if path.endswith("_PC_C") else "decoy" if path == DECOY else "other"
        item, noise = refs.get("Equippable"), refs.get("noise")
        if item is not None and (not item or item & 1):
            raise WireError("effect_equippable")
        held = self.actors.at(item, row) if item else None
        if (noise is None) != (self.build in NO_WRAPPER):
            raise WireError("effect_noise_layout")
        if noise is not None:
            ref = noise
            for expected in WRAPPED:
                label, outer = self.registry.get(ref, (None, None))
                if not ref or not ref & 1 or label != expected:
                    raise WireError("effect_noise")
                ref = outer
            if ref is not None:
                raise WireError("effect_noise")
        return {
            "actor_net_guid": actor, "actor_class": path, "actor_open_ordinal": opened["physical_row_ordinal"],
            "emitter_kind": kind, "component_net_guid": component, "component_path": name,
            "equippable_net_guid": item, "equippable_class": held["class_path"] if held else None,
            "equippable_open_ordinal": held["physical_row_ordinal"] if held else None,
            "wrapped_noise_net_guid": noise,
        }

    def decode(self, rows):
        controller = self._identity(rows)
        first, wait, floats, objects, position, rotation, clock = (row for _, row in rows)
        container = _ref(first)
        name, kind = self._container(container)
        if (_ref(wait) != 0 or not valid_window(clock["raw_bits"], clock["bit_count"], 32)
                or clock["raw_bits"] != struct.pack("<f", -1.)
                or clock["value_f64"] not in (None, -1.)):
            raise WireError("effect_sentinels")
        # A float width can compare equal to the integer in a cached key.
        for row in (floats, objects):
            if not valid_window(row["raw_bits"], row["bit_count"]):
                raise WireError("effect_array_width")
        vals = self._arrays(3, floats["raw_bits"], floats["bit_count"], floats["value_str"])
        expected = ("Intensity", "Flag", "Material", "Count")
        if (tuple(vals) != tuple(k for k in expected if k in vals) or "Material" not in vals
                or not vals["Material"].is_integer() or not 0 <= vals["Material"] <= 255
                or ("Count" in vals and (not vals["Count"].is_integer() or vals["Count"] <= 0))):
            raise WireError("effect_float_layout")
        refs = self._arrays(11, objects["raw_bits"], objects["bit_count"], objects["value_str"])
        emitter = self._emitter(first, refs)
        return {
            **emitter, "kind": kind, "container_net_guid": container, "container_path": name,
            "controller_open_ordinal": controller, "start_movement_time": -1.,
            "position": _position(position), "yaw_degrees": _yaw(rotation),
            **{k.lower(): vals.get(k) for k in expected},
        }
