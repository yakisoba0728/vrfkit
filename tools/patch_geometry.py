"""Retrospective geometry and distance comparisons for one patch actor.

Fit the grid from repeated point coordinates. Status, cell flags and travel
distances do not participate in the fit. World units apply to coordinates
and offsets, grid steps to the travel fields.
"""
from __future__ import annotations

from collections import Counter
import math
from statistics import median
import struct

from fragment_paths import DIAGONAL, GridPaths
from wire_bits import WireError, finite_measurements

GRID_EPS = 1e-5
RAY_EPS = .01
RADIUS_EPS = .1


def _point_mean(distances):
    """Round after each addition and the final division, in transmitted order."""
    def single(x):
        try:
            return struct.unpack("<f", struct.pack("<f", x))[0]
        except OverflowError as exc:
            raise WireError("fragment_mean_overflow") from exc

    total = 0.
    for d in distances:
        total = single(total + d)
    return single(total / len(distances))


def _frame(fields, spawn, step):
    # The spawn is quantized, and a few early grids translate by 15 units.
    # Use the spawn only to identify which repeat of the grid is near zero.
    bins = Counter()
    points = []
    for f in fields:
        for p in f["ConvexHullPoints"]:
            delta = [p[k] - spawn[k] for k in (0, 1)]
            if not all(map(math.isfinite, delta)):
                raise WireError("fragment_coordinate")
            xy = tuple(p[k] - round(delta[k] / step) * step for k in (0, 1))
            tag = tuple(round(q, 3) for q in xy)
            bins[tag] += 1
            points.append((tag, xy))
    if not bins:
        raise WireError("fragment_origin_ambiguous")
    first, *others = bins.most_common(2)
    best, count = first
    second = others[0][1] if others else 0
    if count == second:
        raise WireError("fragment_origin_ambiguous")
    center = [median(xy[k] for tag, xy in points if tag == best) for k in (0, 1)]
    return {"origin_xy": center, "spacing": step, "origin_votes": count, "runner_up_votes": second}


def _corner(point, center, step):
    x, y = point[0] - center[0], point[1] - center[1]
    i, j = round(x / step), round(y / step)
    if max(abs(x - i * step), abs(y - j * step)) <= GRID_EPS:
        return i, j
    return None


def _inside(f, xy, turns):
    u, v = xy
    for _ in range(turns):
        u, v = v, -u
    return u in (f["X"], f["X"] + 1) and v in (f["Y"], f["Y"] + 1)


def _rotation(frame, fields, corners, box, yaw):
    scores = [sum(_inside(f, node, turns) for f, nodes in zip(fields, corners, strict=True)
                  for node in nodes if node is not None) for turns in range(4)]
    top = max(scores)
    turns = 0
    if box:
        turns = scores.index(top) if scores.count(top) == 1 else None
    frame.update(rotation_scores=scores, quarter_turns=turns, matches_spawn_yaw=(
        turns == round(yaw / 90) % 4 if box and turns is not None and yaw is not None else None))


def _circle(f, center, step, spawn, radius):
    far = max(math.hypot(center[0] + i * step - spawn[0], center[1] + j * step - spawn[1])
              for i in (f["X"], f["X"] + 1) for j in (f["Y"], f["Y"] + 1))
    errors = [math.hypot(x - spawn[0], y - spawn[1]) - radius for x, y, _ in f["ConvexHullPoints"]]
    touches = any(abs(d) <= RADIUS_EPS for d in errors)
    return {"farthest_corner": far, "touches_radius": touches,
            "outer_evidence": far > radius and (touches or bool(f["ExteriorSegments"]))}, errors


def _fit(box, near, advance, diagonal, travel, offset):
    if box:
        if not diagonal and abs(advance - 20) <= RAY_EPS:
            return "axis_20" if abs(offset) <= RAY_EPS else None
        return "minus_25" if abs(offset + 25) <= RAY_EPS else None
    if near:
        return "radius" if abs(offset) <= RAY_EPS else None
    if abs(offset - 2) <= RAY_EPS:
        return "plus_2"
    if abs(offset + 1) <= RAY_EPS:
        return "minus_1"
    if abs(advance - 1) <= RAY_EPS and -RAY_EPS <= travel <= 3 + RAY_EPS:
        return "one_unit_limit"
    return None


def _rays(i, points, distances, nodes, step, box, near):
    """All aligned corners in the polygon, including contradicted candidates."""
    x, y, _ = points[i]
    rays = []
    for j, node in enumerate(nodes):
        if node is None:
            continue
        u, v, _ = points[j]
        small, advance = sorted((abs(x - u), abs(y - v)))
        diagonal = small > RAY_EPS
        if diagonal and advance - small > RAY_EPS:
            continue
        travel = (distances[i] - distances[j]) * step / (DIAGONAL if diagonal else 1)
        offset = travel - advance
        rays.append({"from_index": j, "diagonal": diagonal, "advance": advance, "offset": offset,
                     "fit": _fit(box, near, advance, diagonal, travel, offset)})
    return rays


def compare(items, spawn, radius, *, box=False, yaw=None):
    """Return the grid evidence and one comparison for each original write."""
    if not items:
        return None, []
    if (not finite_measurements(spawn, size=2) or yaw is not None and not finite_measurements((yaw,))
            or not box and (not finite_measurements((radius,)) or radius <= 0)):
        raise WireError("fragment_frame")
    fields = [r["fields"] for r in items]
    step = 200 if box else 160
    frame = _frame(fields, spawn, step)
    center = frame["origin_xy"]
    corners = [[_corner(p, center, step) for p in f["ConvexHullPoints"]] for f in fields]
    _rotation(frame, fields, corners, box, yaw)
    turns = frame["quarter_turns"]
    paths = GridPaths()
    rows = []
    for item, f, nodes in zip(items, fields, corners, strict=True):
        points = f["ConvexHullPoints"]
        ds = f.get("ConvexHullTravelDistances")
        mean_error = f["TravelDistance"] - math.fsum(ds) / len(ds) if ds else None
        average = _point_mean(ds) if ds else None
        same_mean = (struct.pack("<f", average) == struct.pack("<f", f["TravelDistance"]) if ds else None)
        circle, errors = (None, None) if box else _circle(f, center, step, spawn, radius)
        vertices = []
        for i, node in enumerate(nodes):
            path, rays = None, None
            radial = errors[i] if errors is not None else None
            if ds:
                if node is None:
                    near = radial is not None and abs(radial) <= RADIUS_EPS
                    rays = _rays(i, points, ds, nodes, step, box, near)
                else:
                    path = paths.add(node, ds[i], points[i][2], item, i)
            vertices.append({
                "point_index": i, "node": list(node) if node is not None else None,
                "in_named_square": (_inside(f, node, turns)
                                    if node is not None and turns is not None else None),
                "radius_error": radial, "path": path, "rays": rays,
                "matching_rays": sum(r["fit"] is not None for r in rays) if rays is not None else None,
            })
        rows.append({"circle": circle, "mean_error": mean_error, "point_mean_f32": average,
                     "matches_point_mean_f32": same_mean, "vertices": vertices})
    paths.link()
    return frame, rows
