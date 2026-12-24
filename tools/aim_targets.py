"""Read the attachment and TargetID writes sent when an aim target opens.

The byte is local to a target registration. Its reuse is checked separately
from decoding. Keep all windows, including any attachment child emitted
beside the original array, even if the sequence prediction disagrees.
"""
from __future__ import annotations

from itertools import groupby

from inventory_slots import BUILDS, reference
from wire_bits import InputError, WireError, parse_array

PREFIX = "/Script/InputTooling.AimTooling"
SKELETAL = PREFIX + "SkeletalTargetComponent"
POINTS = PREFIX + "PointsTargetComponent"
COMPONENTS = {SKELETAL: "PMAimToolingTarget", POINTS: "PMAimToolingPointsTarget"}
SEEKER = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C"
SEEKER_COMPONENT = "AimToolingSkeletalTarget"
TARGET_NAMES = frozenset((*COMPONENTS.values(), SEEKER_COMPONENT))
SEEKER_BUILDS = {"++Ares-Core+release-" + v for v in (
    "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02", "12.03", "12.06",
    "12.07", "13.01", "13.02", "13.04", "13.05", "13.08", "13.10", "13.11", "china-13.11",
)}
POINT_BUILDS = BUILDS - {"++Ares-Core+release-" + v for v in ("12.10", "12.11", "13.00")}
PARENTS = {SKELETAL: {"CollisionCylinder"},
           POINTS: {"TheScene", "CollisionCylinder", "Collision", "SageWallCollision"}}
MEMBERS = {2: ("AttachParent", 4168371630), 4: ("AttachChildren", 810359350), 5: ("AttachChildren", 204961225),
           14: ("bShouldBeAttached", 78135473), 19: ("TargetID", 2097128563)}
ORDER = {SKELETAL: (2, 14, 19), POINTS: (2, 4, 14, 19)}
EXPANDED = (2, 5, 4, 14, 19)
COORDS = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path")
TYPES = {"value_bool": bool, "value_i64": int, "value_f64": float, "value_str": str}


def _key(row):
    return row.get("checkpoint_index"), row.get("checkpoint_id"), *(row[k] for k in COORDS)


def grouped(pairs):
    for _, entries in groupby(pairs, key=lambda pair: _key(pair[1])):
        yield list(entries)


def _check_value(row, column=None, value=None):
    for key, kind in TYPES.items():
        v = row[key]
        if v is not None and (column != key or type(v) is not kind or v != value):
            raise WireError("aim_typed_value")


def _point(row, child):
    _check_value(row)
    try:
        size, count, fields = parse_array(row["raw_bits"], row["bit_count"], {5}, canonical=True)
    except InputError as error:
        raise WireError("aim_children_window") from error
    if (size, count, len(fields)) != (1, 1, 1):
        raise WireError("aim_children_shape")
    _, _, width, raw = fields[0]
    point = reference(raw, width)
    if child is not None:
        if (child["bit_count"] != width or child["raw_bits"] != raw or child["value_i64"] is None):
            raise WireError("aim_child_window")
        _check_value(child, "value_i64", point)
    return point


def _byte(row, width):
    data = row["raw_bits"]
    if row["bit_count"] != width or not isinstance(data, bytes) or len(data) != 1:
        raise WireError("aim_byte")
    return data[0]


class Decoder:
    def __init__(self, build, declared, registry, actors, scope=None):
        self.build, self.declared = build, declared
        self.registry, self.actors, self.scope = registry, actors, scope

    def _members(self, rows):
        i, first = rows[0]
        path = first["group_path"]
        if (self.build not in BUILDS or path not in COMPONENTS or first.get("checkpoint_index") != self.scope
                or (self.scope is None) != (first.get("checkpoint_id") is None)):
            raise WireError("aim_scope")
        if path == POINTS and (self.scope is not None or self.build not in POINT_BUILDS):
            raise WireError("aim_point_scope")
        order = tuple(r["handle"] for _, r in rows)
        if order != ORDER[path] and not (path == POINTS and order == EXPANDED):
            raise WireError("aim_order")
        declaration = self.declared.get(path, {})
        if path == POINTS and declaration.get(5) != MEMBERS[5]:
            raise WireError("aim_child_declaration")
        for offset, (j, r) in enumerate(rows):
            if j != i + offset or _key(r) != _key(first):
                raise WireError("aim_coordinates")
            h = r["handle"]
            # A projected array member has a qualified name and null
            # checksum. Its declaration still carries the member checksum.
            pair = ("AttachChildren[0].AttachChildren", None) if h == 5 else MEMBERS[h]
            if declaration.get(h) != MEMBERS[h] or (r["field_name"], r["compatible_checksum"]) != pair:
                raise WireError("aim_declaration")
        return first

    def _component(self, obj, actor, names):
        path, parent = self.registry.get(obj, (None, None))
        if not obj or obj & 1 or obj == actor or parent != actor or path not in names:
            raise WireError("aim_component")
        return path

    def decode(self, rows):
        if not rows:
            raise WireError("aim_empty")
        row = self._members(rows)
        actor, obj, group = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
        opening = self.actors.at(actor, row)
        if (not opening or actor & 1 or any(row[k] != opening[k] for k in ("time_ms", "packet_id", "channel_index"))):
            raise WireError("aim_open")
        expected = COMPONENTS[group]
        if opening["class_path"] == SEEKER:
            if group != SKELETAL or self.scope is not None or self.build not in SEEKER_BUILDS:
                raise WireError("aim_seeker_scope")
            expected = SEEKER_COMPONENT
        component = self._component(obj, actor, {expected})
        parent = reference(row["raw_bits"], row["bit_count"])
        _check_value(row, "value_i64", parent)
        parent_path = self._component(parent, actor, PARENTS[group])
        point = None
        if group == POINTS:
            child = rows[1][1] if len(rows) == len(EXPANDED) else None
            point = _point(rows[-3][1], child)
            self._component(point, actor, {"PMAimToolingTargetPoint"})
        flag, target = rows[-2][1], rows[-1][1]
        if _byte(flag, 1) != 1:
            raise WireError("aim_attachment")
        _check_value(flag, "value_bool", True)
        code = _byte(target, 8)
        if code == 255:
            raise WireError("aim_unobserved_id")
        _check_value(target, "value_i64", code)
        return {"target_id": code, "actor_class": opening["class_path"],
                "actor_open_ordinal": opening["physical_row_ordinal"], "component_path": component,
                "parent_net_guid": parent, "parent_path": parent_path, "point_net_guid": point,
                "should_be_attached": True}
