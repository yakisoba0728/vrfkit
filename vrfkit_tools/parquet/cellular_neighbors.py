"""Adjacent node evidence and optional Thorne world-space comparisons."""
from __future__ import annotations

from itertools import product
import math
import struct

from ..wire import finite_measurements
from .cellular_grid import MAX_FLOAT, UP
from .effect_signals import SLOW

AXES = ((1, 0), (0, 1), (-1, 0), (0, -1))


def _float(value):
    return struct.unpack("<f", struct.pack("<f", value))[0]


DIAGONAL = _float(math.sqrt(2))


def _frame(opened):
    x, y, yaw = (opened.get(k) for k in ("spawn_x", "spawn_y", "spawn_yaw"))
    if opened["class_path"] != SLOW or not finite_measurements((x, y, yaw)) or yaw % 90 == 45:
        return None
    return dict(origin_xy=(x, y), spacing=200, quarter_turns=math.floor((yaw % 360) / 90 + .5) % 4)


def _point(xy, frame):
    x, y = xy
    u, v = AXES[frame["quarter_turns"]]
    a, b = frame["origin_xy"]
    return a + frame["spacing"] * (x * u - y * v), b + frame["spacing"] * (x * v + y * u)


def _neighbors(node, table):
    x, y = node["xy"]
    nearby, prior, level = [], [], []
    for dx, dy in product((-1, 0, 1), repeat=2):
        other = table.get((x + dx, y + dy))
        if other is None or other["status"] != 3:
            continue
        nearby.append(other["index"])
        if node is other or node["status"] == 0 or node["distance"] == MAX_FLOAT:
            continue
        step = DIAGONAL if dx and dy else 1
        if _float(other["distance"] + step) == node["distance"]:
            prior.append(other["index"])
            if all(node[k] == other[k] for k in ("floor_z", "ceiling_z")):
                level.append(other["index"])
    node.update(nearby_state_3=nearby, step_from=prior, step_with_same_heights=level)


def _planes(table):
    for (x, y), node in table.items():
        normal = node["normal"]
        if node["status"] != 3 or normal == UP:
            continue
        for dx, dy in ((1, 0), (0, 1), (1, 1), (-1, 1)):
            to = table.get((x + dx, y + dy))
            if not to or to["status"] != 3:
                continue
            dz = to["floor_z"] - node["floor_z"]
            if abs(dz) <= .1 or any(abs(round(a * 32767) - round(b * 32767)) > 3
                                     for a, b in zip(normal, to["normal"], strict=True)):
                continue
            vx, vy = (b - a for a, b in zip(node["world_xy"], to["world_xy"], strict=True))
            residual = normal[0] * vx + normal[1] * vy + normal[2] * dz
            yield {"from": node["index"], "to": to["index"], "plane_residual": residual,
                   "within_tolerance": abs(residual) <= .05}


def compare(grid):
    if not grid["nodes"]:
        return dict(grid, frame=None, plane_checks=None, max_matches_state_3=None)
    frame = _frame(grid["open"])
    table = {node["xy"]: dict(node, index=i) for i, node in enumerate(grid["nodes"])}
    for xy, node in table.items():
        node["world_xy"] = _point(xy, frame) if frame else None
        _neighbors(node, table)
    maximum = max(node["distance"] for node in table.values() if node["status"] == 3)
    return dict(grid, nodes=list(table.values()), frame=frame, plane_checks=list(_planes(table)) if frame else None,
                max_matches_state_3=maximum == grid["max_distance"])


def square(grid, sample):
    frame = grid["frame"]
    if not frame:
        return None
    u, v = AXES[frame["quarter_turns"]]
    x = (sample["pos_x"] - frame["origin_xy"][0]) / frame["spacing"]
    y = (sample["pos_y"] - frame["origin_xy"][1]) / frame["spacing"]
    i, j = math.floor(x * u + y * v), math.floor(y * u - x * v)
    corners = []
    for a, b in product((i, i + 1), (j, j + 1)):
        if grid["min"][0] <= a <= grid["max"][0] and grid["min"][1] <= b <= grid["max"][1]:
            index = (b - grid["min"][1]) * grid["line_size"] + a - grid["min"][0]
            node = grid["nodes"][index]
            corners.append(dict(index=index, status=node["status"], height_above_floor=sample["pos_z"] - node["floor_z"]))
    return dict(lower_xy=(i, j), corners=corners, has_state_3=any(q["status"] == 3 for q in corners))
