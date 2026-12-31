"""Strict cellular patch call framing, local node identities and state constraints."""
from __future__ import annotations

import math
import struct

from ..wire import (InputError, WireError, check_typed_column, parse_array, same_coordinates,
                    same_number, valid_window)
from .effect_signals import SLOW
from .export_scan import character_asset, release_builds
from .parameters import CACHE
from .patch_components import OWNER_BUILDS
from .table_delta import Float32, check_delta

GRID = "NetMulticastUpdateNodeGrid"
PARAMETERS = "/Script/ShooterGame.CellularPatch:" + GRID
PIT = character_asset("Pandemic/S0/Ability_X/Patch_Pandemic_X_Circular")
BUILDS = {SLOW: OWNER_BUILDS[SLOW.rsplit(".", 1)[-1]], PIT: release_builds("11.09 12.00")}
SLOTS = {SLOW: 3, PIT: 1}
BOUNDS = (("X", 2015810256), ("Y", 2039689165), ("X", 1675081106), ("Y", 1650608271),
          ("LowestNode", 640684540), ("HeighestNode", 2293516150), ("MaxDistance", 934544349))
NODE = (("FloorZ", 613356914, 32), ("CeilingZ", 1009425482, 32), ("Distance", 2487721383, 32),
        ("Normal", 3801603171, 48), ("bEdgePoint", 2228541529, 1), ("Status", 2922277532, 3))
LAYOUT = {**dict(enumerate(BOUNDS)), 7: ("NodeArray", 303536822),
          **{i: (k, crc) for i, (k, crc, width) in enumerate(NODE, 8)},
          15: ("bPatchIsValid", 87046630), 16: ("LineSize", 1192550726)}
WIDTHS = [(i, width) for i, (_, _, width) in enumerate(NODE, 8)]
MAX_FLOAT = float.fromhex("0x1.fffffep+127")
UP = (0., 0., 1.)
ZERO = (0., 0., 0.)


def opening(build, row, actors, declared, slots, command):
    opened = actors.on_channel(row) if same_coordinates(row, row) else None
    path = opened["class_path"] if opened else None
    if (path not in slots or build not in BUILDS[path] or row["object_net_guid"] is not None
            or row["group_path"] != path + CACHE or row["handle"] != slots[path]
            or declared.get(path + CACHE, {}).get(row["handle"]) != command):
        raise WireError("cellular_route")
    return opened


def _node(fields, xy, pit):
    if [(leaf.handle, leaf.width) for leaf in fields] != WIDTHS:
        raise WireError("cellular_node_layout")
    floor, ceiling, distance = (struct.unpack("<f", leaf.payload)[0] for leaf in fields[:3])
    normal = tuple((component - 32768) / 32767 for component in struct.unpack("<3H", fields[3].payload))
    edge, status = bool(fields[4].payload[0]), fields[5].payload[0]
    origin = xy == (0, 0)
    if (not all(map(math.isfinite, (floor, ceiling, distance))) or floor > ceiling or distance < 0
            or edge and (not pit or status != 3) or origin and status != 3):
        raise WireError("cellular_node_value")
    if status == 3:
        valid = (abs(sum(n * n for n in normal) - 1) <= .00006 and distance < MAX_FLOAT
                 and (distance == 0) == origin)
    elif status == 2:
        valid = normal == UP and 0 < distance < MAX_FLOAT
    elif status == 4:
        valid = normal == UP and (distance == MAX_FLOAT or pit and distance > 0)
    elif status == 0:
        valid = normal == ZERO and floor == ceiling == distance == 0
    else:
        valid = False
    if not valid:
        raise WireError("cellular_node_state")
    return dict(xy=xy, floor_z=floor, ceiling_z=ceiling, distance=distance,
                normal=normal, edge_point=edge, status=status)


def _unpack(row, lo, stride, count, pit):
    # One count and one 1-based index per node. At 128 each needs a second byte.
    expected = 16 + 260 * count + 8 * (max(0, count - 127) + (count >= 128))
    if row["bit_count"] != expected:
        raise WireError("cellular_array_bits")
    try:
        delta = parse_array(row["raw_bits"], expected, range(8, 14), canonical=True)
    except InputError as exc:
        raise WireError("cellular_array") from exc
    if delta.capacity != count or delta.elements != count or len(delta.leaves) != count * len(NODE):
        raise WireError("cellular_array_size")
    nodes = []
    for index in range(count):
        leaves = delta.leaves[6 * index:6 * (index + 1)]
        if any(leaf.index != index for leaf in leaves):
            raise WireError("cellular_node_index")
        y, x = divmod(index, stride)
        nodes.append(_node(leaves, (lo[0] + x, lo[1] + y), pit))

    def member(leaf):
        node = nodes[leaf.index]
        offset = leaf.handle - 8
        key = ("floor_z", "ceiling_z", "distance", "normal", "edge_point", "status")[offset]
        value = node[key]
        return NODE[offset][0], Float32(value) if offset < 3 else value

    check_delta(row, delta, member, "cellular_parameter")
    return nodes


def _params(run):
    if len(run) not in (9, 10):
        raise WireError("cellular_count")
    start, first = run[0]
    values = {}
    for offset, (ordinal, row) in enumerate(run):
        key = offset if offset < len(run) - 2 else 17 + offset - len(run)
        name, crc = LAYOUT[key]
        if (not same_coordinates(row, first) or ordinal != start + offset or row["field_name"] != GRID + "." + name
                or row["compatible_checksum"] != crc):
            raise WireError("cellular_parameter")
        raw, size = row["raw_bits"], row["bit_count"]
        if key == 7:
            check_typed_column(row, "value_str", "cellular_parameter")
            values[key] = row
        elif key == 15:
            if not valid_window(raw, size, 1) or raw[0] > 1:
                raise WireError("cellular_valid_bit")
            values[key] = bool(raw[0])
            check_typed_column(row, "value_bool", "cellular_parameter", expected=values[key])
        else:
            if not valid_window(raw, size, 32):
                raise WireError("cellular_scalar_width")
            floating = key in (4, 5, 6)
            values[key], = struct.unpack("<f" if floating else "<i", raw)
            column = "value_f64" if floating else "value_i64"
            check_typed_column(row, column, "cellular_parameter")
            if row.get(column) is not None and not same_number(row[column], values[key]):
                raise WireError("cellular_parameter")
    return values


def grid(run, build, declared, actors):
    if not run or declared.get(PARAMETERS) != LAYOUT:
        raise WireError("cellular_declaration")
    event = opening(build, run[0][1], actors, declared, SLOTS, (GRID, 29324730))
    pit = event["class_path"] == PIT
    values = _params(run)
    low, high = (values[0], values[1]), (values[2], values[3])
    floor, ceiling, distance, valid, stride = (values[key] for key in (4, 5, 6, 15, 16))
    area = stride * (1 + high[1] - low[1])
    if max(low) > 0 or min(high) < 0 or stride != 1 + high[0] - low[0] or area > 169:
        raise WireError("cellular_bounds")
    nodes = None
    if valid and 7 in values:
        nodes = _unpack(values[7], low, stride, area, pit)
        active = [node for node in nodes if node["status"] == 3]
        if (min(node["floor_z"] for node in active) != floor or max(node["ceiling_z"] for node in active) != ceiling
                or all(node["distance"] != distance for node in active)):
            raise WireError("cellular_extrema")
    elif (valid or 7 in values or pit or build not in release_builds("11.09 13.01 13.05")
          or (area, floor, ceiling, distance) != (1, MAX_FLOAT, -MAX_FLOAT, 0)):
        raise WireError("cellular_invalid_form")
    return dict(open=event, min=low, max=high, line_size=stride, patch_is_valid=valid,
                lowest_node=floor, highest_node=ceiling, max_distance=distance, nodes=nodes)
