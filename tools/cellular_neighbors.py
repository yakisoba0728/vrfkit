"""Independent geometry and distance comparisons on decoded FPatchNode grids.

Grid cells are squares between nodes. The optional world coordinates use
the Thorne model only. A nearby point does not establish a player effect.
"""
from __future__ import annotations

import math
import struct

from cellular_grid import MAX_FLOAT, THORNE, UP
from wire_bits import finite_measurements

SPACING = 200
TURN = ((1, 0), (0, 1), (-1, 0), (0, -1))


def _single(v):
    return struct.unpack("<f", struct.pack("<f", v))[0]


DIAGONAL = _single(math.sqrt(2))


def _frame(opened):
    if opened["class_path"] != THORNE:
        return None
    x, y, yaw = (opened.get(k) for k in ("spawn_x", "spawn_y", "spawn_yaw"))
    if not finite_measurements((x, y, yaw)) or yaw % 90 == 45:
        return None
    return {"origin_xy": (x, y), "spacing": SPACING, "quarter_turns": math.floor(yaw % 360 / 90 + .5) % 4}


def _world(frame, xy):
    x, y = xy
    u, v = TURN[frame["quarter_turns"]]
    a, b = frame["origin_xy"]
    return a + frame["spacing"] * (x * u - y * v), b + frame["spacing"] * (x * v + y * u)


def _links(q, lookup):
    x, y = q["xy"]
    nearby, previous, copied = [], [], []
    for u in range(x - 1, x + 2):
        for v in range(y - 1, y + 2):
            other = lookup.get((u, v))
            if not other or other["status"] != 3:
                continue
            nearby.append(other["index"])
            if (q["status"] == 0 or q["distance"] == MAX_FLOAT or (u == x and v == y)):
                continue
            step = DIAGONAL if u != x and v != y else 1
            if _single(other["distance"] + step) == q["distance"]:
                previous.append(other["index"])
                if q["floor_z"] == other["floor_z"] and q["ceiling_z"] == other["ceiling_z"]:
                    copied.append(other["index"])
    return {"nearby_state_3": nearby, "step_from": previous, "step_with_same_heights": copied}


def _planes(lookup):
    """Check adjacent inclined samples. Keep disagreements as well as fits."""
    for (x, y), q in lookup.items():
        n = q["normal"]
        if q["status"] != 3 or n == UP:
            continue
        for dx, dy in ((1, 0), (0, 1), (1, 1), (-1, 1)):
            r = lookup.get((x + dx, y + dy))
            if not r or r["status"] != 3:
                continue
            z = r["floor_z"] - q["floor_z"]
            if abs(z) <= .1 or any(abs(round(a * 32767) - round(b * 32767)) > 3
                                  for a, b in zip(n, r["normal"], strict=True)):
                continue
            vx, vy = (b - a for a, b in zip(q["world_xy"], r["world_xy"], strict=True))
            residual = n[0] * vx + n[1] * vy + n[2] * z
            yield {"from": q["index"], "to": r["index"], "plane_residual": residual,
                   "within_tolerance": abs(residual) <= .05}


def analyze(grid):
    """Retain network order and list all witnesses for each node."""
    if not grid["nodes"]:
        return {"frame": None, "nodes": None, "plane_checks": None, "max_matches_state_3": None}
    frame = _frame(grid["open"])
    lookup = {q["xy"]: dict(q, index=i) for i, q in enumerate(grid["nodes"])}
    for q in lookup.values():
        q["world_xy"] = _world(frame, q["xy"]) if frame else None
        q.update(_links(q, lookup))
    maximum = max(q["distance"] for q in lookup.values() if q["status"] == 3)
    return {"frame": frame, "nodes": list(lookup.values()), "plane_checks": list(_planes(lookup)) if frame else None,
            "max_matches_state_3": maximum == grid["max_distance"]}


def square(grid, position):
    """Compare one player sample to the four corners around its XY position."""
    frame = grid["frame"]
    if not frame:
        return None
    u, v = TURN[frame["quarter_turns"]]
    x = (position["pos_x"] - frame["origin_xy"][0]) / frame["spacing"]
    y = (position["pos_y"] - frame["origin_xy"][1]) / frame["spacing"]
    i, j = math.floor(x * u + y * v), math.floor(y * u - x * v)
    corners = []
    for a in (i, i + 1):
        for b in (j, j + 1):
            if grid["min"][0] <= a <= grid["max"][0] and grid["min"][1] <= b <= grid["max"][1]:
                idx = (b - grid["min"][1]) * grid["line_size"] + a - grid["min"][0]
                q = grid["nodes"][idx]
                corners.append({"index": idx, "status": q["status"],
                                "height_above_floor": position["pos_z"] - q["floor_z"]})
    return {"lower_xy": (i, j), "corners": corners, "has_state_3": any(q["status"] == 3 for q in corners)}
