"""Read NewGrid on the measured main-stream CellularPatch calls.

The two X/Y pairs are declared under different FIntPoint parents. Outside
these actor routes the same final field names carry no grid evidence.
"""
from __future__ import annotations

import math
import struct

from inventory_slots import BUILDS
from wire_bits import InputError, WireError, parse_array, same_coordinates, valid_window

PREFIX = "++Ares-Core+release-"
CNC = "_ClassNetCache"
GRID = "NetMulticastUpdateNodeGrid"
ARGS = "/Script/ShooterGame.CellularPatch:" + GRID
THORNE = ("/Game/Characters/Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production."
          "Patch_Thorne_4_SlowField_Production_C")
PANDEMIC = ("/Game/Characters/Pandemic/S0/Ability_X/Patch_Pandemic_X_Circular."
            "Patch_Pandemic_X_Circular_C")
VERSIONS = {
    THORNE: frozenset(("11.06 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 "
                       "12.06 12.07 12.08 12.09 13.01 13.02 13.04 13.05 13.09 13.10 13.11 "
                       "china-13.11").split()),
    PANDEMIC: frozenset(("11.09", "12.00")),
}
SLOTS = {THORNE: 3, PANDEMIC: 1}
PARAMS = {
    0: ("X", 2015810256), 1: ("Y", 2039689165), 2: ("X", 1675081106), 3: ("Y", 1650608271),
    4: ("LowestNode", 640684540), 5: ("HeighestNode", 2293516150), 6: ("MaxDistance", 934544349),
    7: ("NodeArray", 303536822), 8: ("FloorZ", 613356914), 9: ("CeilingZ", 1009425482),
    10: ("Distance", 2487721383), 11: ("Normal", 3801603171), 12: ("bEdgePoint", 2228541529),
    13: ("Status", 2922277532), 15: ("bPatchIsValid", 87046630), 16: ("LineSize", 1192550726),
}
MAX_FLOAT = float.fromhex("0x1.fffffep+127")
UP = (0., 0., 1.)
ZERO = (0., 0., 0.)
ORIGIN = (0, 0)
MAX_NODES = 169
COORD = ("time_ms", "packet_id", "actor_net_guid", "channel_index", "object_net_guid", "group_path", "handle")


def route(build, row, actors, declared, fn, slot, checksum):
    """Require an in-lifetime actor RPC with its own build and cache."""
    if not same_coordinates(row, row):
        raise WireError("cellular_route")
    actor = row["actor_net_guid"]
    opened = actors.at(actor, row)
    path = opened["class_path"] if opened else None
    version = build.removeprefix(PREFIX)
    if (build not in BUILDS or version not in VERSIONS.get(path, ())
            or row["object_net_guid"] is not None or row["channel_index"] != opened["channel_index"]
            or row["group_path"] != path + CNC or row["handle"] != slot.get(path)
            or declared.get(path + CNC, {}).get(row["handle"]) != (fn, checksum)):
        raise WireError("cellular_route")
    return opened


def _node(xy, fields, pandemic):
    if [(h, w) for _, h, w, _ in fields] != [(8, 32), (9, 32), (10, 32), (11, 48), (12, 1), (13, 3)]:
        raise WireError("cellular_node_layout")
    floor, ceiling, distance = (struct.unpack("<f", r[3])[0] for r in fields[:3])
    normal = tuple((n - 32768) / 32767 for n in struct.unpack("<3H", fields[3][3]))
    edge, status = bool(fields[4][3][0]), fields[5][3][0]
    if (not all(map(math.isfinite, (floor, ceiling, distance))) or floor > ceiling or distance < 0
            or (edge and (not pandemic or status != 3)) or (xy == ORIGIN and status != 3)):
        raise WireError("cellular_node_value")
    if status == 0:
        valid = floor == ceiling == distance == 0 and normal == ZERO
    elif status == 2:
        valid = normal == UP and 0 < distance < MAX_FLOAT
    elif status == 3:
        valid = (abs(sum(n * n for n in normal) - 1) <= .00006 and distance < MAX_FLOAT
                 and (distance == 0) == (xy == ORIGIN))
    elif status == 4:
        valid = normal == UP and (distance == MAX_FLOAT or (pandemic and distance > 0))
    else:
        valid = False
    if not valid:
        raise WireError("cellular_node_state")
    return {"xy": xy, "floor_z": floor, "ceiling_z": ceiling, "distance": distance,
            "normal": normal, "edge_point": edge, "status": status}


def _nodes(row, lo, nx, area, pandemic):
    # One extra packed byte on the count and each index from 128 onward.
    n, raw = row["bit_count"], row["raw_bits"]
    extra = int(area >= 128) + max(area - 127, 0)
    if n != 16 + 260 * area + 8 * extra:
        raise WireError("cellular_array_bits")
    try:
        size, used, leaves = parse_array(raw, n, set(range(8, 14)), canonical=True)
    except InputError as exc:
        raise WireError("cellular_array") from exc
    if size != area or used != area or len(leaves) != 6 * area:
        raise WireError("cellular_array_size")
    nodes = []
    for i in range(area):
        fields = leaves[i * 6:i * 6 + 6]
        if any(f[0] != i for f in fields):
            raise WireError("cellular_node_index")
        y, x = divmod(i, nx)
        nodes.append(_node((lo[0] + x, lo[1] + y), fields, pandemic))
    return nodes


def _parameters(rows):
    if len(rows) not in (9, 10):
        raise WireError("cellular_count")
    slots = [*range(len(rows) - 2), 15, 16]
    start, first = rows[0]
    result = {}
    for j, (h, (ordinal, row)) in enumerate(zip(slots, rows, strict=True)):
        name, checksum = PARAMS[h]
        if (ordinal != start + j or not same_coordinates(row, first)
                or row["field_name"] != GRID + "." + name or row["compatible_checksum"] != checksum
                or any(row[c] is not None for c in ("value_i64", "value_f64", "value_bool", "value_str"))):
            raise WireError("cellular_parameter")
        raw, width = row["raw_bits"], row["bit_count"]
        if h == 7:
            result[h] = row
        elif h == 15:
            if not valid_window(raw, width, 1) or raw[0] > 1:
                raise WireError("cellular_valid_bit")
            result[h] = bool(raw[0])
        else:
            if not valid_window(raw, width, 32):
                raise WireError("cellular_scalar_width")
            result[h], = struct.unpack("<f" if h in (4, 5, 6) else "<i", raw)
    return result


def decode(rows, build, declared, actors):
    """Return all node values or reject the entire call."""
    if not rows or declared.get(ARGS) != PARAMS:
        raise WireError("cellular_declaration")
    opened = route(build, rows[0][1], actors, declared, GRID, SLOTS, 29324730)
    pandemic = opened["class_path"] == PANDEMIC
    values = _parameters(rows)
    lo, hi = (values[0], values[1]), (values[2], values[3])
    low, high, distance, valid, stride = (values[h] for h in (4, 5, 6, 15, 16))
    area = stride * (hi[1] - lo[1] + 1)
    if (max(lo) > 0 or min(hi) < 0 or stride != hi[0] - lo[0] + 1 or area > MAX_NODES):
        raise WireError("cellular_bounds")
    nodes = None
    if valid and 7 in values:
        nodes = _nodes(values[7], lo, stride, area, pandemic)
        state_three = [q for q in nodes if q["status"] == 3]
        if (min(q["floor_z"] for q in state_three) != low or max(q["ceiling_z"] for q in state_three) != high
                or all(q["distance"] != distance for q in state_three)):
            raise WireError("cellular_extrema")
    elif (valid or 7 in values or pandemic or build.removeprefix(PREFIX) not in ("11.09", "13.01", "13.05")
          or (area, low, high, distance) != (1, MAX_FLOAT, -MAX_FLOAT, 0)):
        raise WireError("cellular_invalid_form")
    return {"open": opened, "min": lo, "max": hi, "line_size": stride, "patch_is_valid": valid,
            "lowest_node": low, "highest_node": high, "max_distance": distance, "nodes": nodes}
