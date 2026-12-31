"""Retrospective comparisons on a fitted grid in exported world coordinates."""
from __future__ import annotations

from collections import defaultdict
from itertools import product
import math
from statistics import median
import struct
from typing import NamedTuple

from ..wire import WireError, finite_measurements

DIAGONAL = math.sqrt(2)
GRID_EPS = 1.e-5
RAY_EPS = .01
RADIUS_EPS = .1
LOCATOR = ("physical_row_ordinal", "entry_index", "item_index", "point_index")
NEIGHBORS = tuple((x, y, DIAGONAL if x and y else 1)
                  for x, y in product((-1, 0, 1), repeat=2) if x or y)


def step_counts(x: int, y: int, distance: float) -> list[int] | None:
    """Solve the bounded grid walk including parity of the unused straight steps."""
    if not 0 <= distance <= 64 * DIAGONAL + GRID_EPS:
        return None
    result = None
    for n in range(min(64, int((distance + GRID_EPS) / DIAGONAL)) + 1):
        residual = distance - n * DIAGONAL
        m = round(residual)
        if not 0 <= m <= 64 - n or abs(residual - m) > GRID_EPS:
            continue
        # n diagonals can attain independently any coordinate in [-n,n]
        # congruent to n mod 2. Only a straight step changes this parity.
        spare = m - sum(k - n if k > n else (n - k) % 2 for k in (abs(x), abs(y)))
        if spare >= 0 and spare % 2 == 0:
            if result is not None:
                return None
            result = [m, n]
    return result


class Corner(NamedTuple):
    xy: tuple
    distance: float
    z: float
    address: tuple
    evidence: dict

    @classmethod
    def read(cls, node, distance, height, item, index):
        a, b = sorted(map(abs, node))
        minimum = b - a + a * DIAGONAL
        witness = dict(octile_cost=minimum, octile_match=abs(minimum - distance) <= GRID_EPS,
                       step_counts=step_counts(*node, distance), origin_path=node == (0, 0) and distance == 0,
                       candidate_writes=0, one_predecessor=None)
        return cls(node, distance, height, (*(item[k] for k in LOCATOR[:-1]), index), witness)


def _link(corners):
    # Multiple writes with the same location and distance supply a count
    # and a single earliest address. This keeps dense re-sends inexpensive.
    reached = defaultdict(dict)
    for point in sorted(corners, key=lambda p: p.distance):
        if not point.evidence["origin_path"]:
            x, y = point.xy
            count, first = 0, None
            for dx, dy, step in NEIGHBORS:
                for d, (n, candidate) in reached.get((x + dx, y + dy), {}).items():
                    if abs(d + step - point.distance) > GRID_EPS:
                        continue
                    count += n
                    if first is None or candidate.address < first.address:
                        first = candidate
            if first is None:
                continue
            prior = dict(zip(LOCATOR, first.address, strict=True))
            prior.update(later_write=first.address[:3] > point.address[:3], height_difference=point.z - first.z)
            point.evidence.update(origin_path=True, candidate_writes=count, one_predecessor=prior)
        group = reached[point.xy]
        n, best = group.get(point.distance, (0, point))
        group[point.distance] = n + 1, point if point.address < best.address else best


def _mean(values):
    def rounded(x):
        try:
            return struct.unpack("<f", struct.pack("<f", x))[0]
        except OverflowError as exc:
            raise WireError("fragment_mean_overflow") from exc

    total = 0.
    for number in values:
        total = rounded(total + number)
    return rounded(total / len(values))


def _origin(batch, spawn, step):
    votes = defaultdict(list)
    for data in batch:
        for x, y, _ in data["ConvexHullPoints"]:
            offset = (x - spawn[0], y - spawn[1])
            if not all(map(math.isfinite, offset)):
                raise WireError("fragment_coordinate")
            residue = x - round(offset[0] / step) * step, y - round(offset[1] / step) * step
            votes[tuple(round(v, 3) for v in residue)].append(residue)
    if not votes:
        raise WireError("fragment_origin_ambiguous")
    winner, *rest = sorted(votes.values(), key=len, reverse=True)
    runner = len(rest[0]) if rest else 0
    if len(winner) == runner:
        raise WireError("fragment_origin_ambiguous")
    return dict(origin_xy=list(map(median, zip(*winner))), spacing=step,
                origin_votes=len(winner), runner_up_votes=runner)


def _corner(point, origin, step):
    delta = [point[i] - origin[i] for i in (0, 1)]
    if not all(map(math.isfinite, delta)):
        raise WireError("fragment_coordinate")
    node = tuple(round(d / step) for d in delta)
    if all(abs(d - k * step) <= GRID_EPS for d, k in zip(delta, node, strict=True)):
        return node
    return None


def _inside(data, node, rotation):
    x, y = node
    u, v = ((x, y), (y, -x), (-x, -y), (-y, x))[rotation]
    return u - data["X"] in (0, 1) and v - data["Y"] in (0, 1)


def _circle(data, origin, step, spawn, radius):
    x, y = data["X"], data["Y"]
    maximum = max(math.hypot(origin[0] + i * step - spawn[0], origin[1] + j * step - spawn[1])
                  for i, j in product((x, x + 1), (y, y + 1)))
    offsets = [math.hypot(px - spawn[0], py - spawn[1]) - radius for px, py, _ in data["ConvexHullPoints"]]
    touches = any(abs(v) <= RADIUS_EPS for v in offsets)
    return dict(farthest_corner=maximum, touches_radius=touches,
                outer_evidence=maximum > radius and (touches or bool(data["ExteriorSegments"]))), offsets


def _fit(box, near, advance, diagonal, travel, offset):
    if box:
        if not diagonal and abs(advance - 20) <= RAY_EPS:
            return "axis_20" if abs(offset) <= RAY_EPS else None
        return "minus_25" if abs(offset + 25) <= RAY_EPS else None
    if near:
        return "radius" if abs(offset) <= RAY_EPS else None
    for expected, label in ((2, "plus_2"), (-1, "minus_1")):
        if abs(offset - expected) <= RAY_EPS:
            return label
    if abs(advance - 1) <= RAY_EPS and -RAY_EPS <= travel <= 3 + RAY_EPS:
        return "one_unit_limit"
    return None


def _rays(i, points, distances, nodes, step, box, radial):
    x, y, _ = points[i]
    near = radial is not None and abs(radial) <= RADIUS_EPS
    for j, node in enumerate(nodes):
        if node is None:
            continue
        dx, dy = sorted((abs(x - points[j][0]), abs(y - points[j][1])))
        diagonal = dx > RAY_EPS
        if diagonal and dy - dx > RAY_EPS:
            continue
        travel = (distances[i] - distances[j]) * step / (DIAGONAL if diagonal else 1)
        delta = travel - dy
        yield dict(from_index=j, diagonal=diagonal, advance=dy, offset=delta,
                   fit=_fit(box, near, dy, diagonal, travel, delta))


def compare(items, records, spawn, radius, box, yaw):
    if not items:
        return None
    if (not finite_measurements(spawn, size=2) or yaw is not None and not finite_measurements((yaw,))
            or not box and (not finite_measurements((radius,)) or radius <= 0)):
        raise WireError("fragment_frame")
    data = [row["fields"] for row in items]
    step = 200 if box else 160
    frame = _origin(data, spawn, step)
    center = frame["origin_xy"]
    grids = [[_corner(p, center, step) for p in row["ConvexHullPoints"]] for row in data]
    scores = [sum(_inside(row, xy, r) for row, grid in zip(data, grids, strict=True)
                  for xy in grid if xy is not None) for r in range(4)]
    best = max(scores)
    rotation = (scores.index(best) if scores.count(best) == 1 else None) if box else 0
    aligned = rotation == round(yaw / 90) % 4 if box and rotation is not None and yaw is not None else None
    frame.update(quarter_turns=rotation, matches_spawn_yaw=aligned, rotation_scores=scores)
    corners = []
    for record, item, row, grid in zip(records, items, data, grids, strict=True):
        points, distances = row["ConvexHullPoints"], row.get("ConvexHullTravelDistances")
        mean = diff = same = None
        if distances:
            diff = row["TravelDistance"] - math.fsum(distances) / len(distances)
            mean = _mean(distances)
            same = struct.pack("<f", mean) == struct.pack("<f", row["TravelDistance"])
        circle, offsets = (None, None) if box else _circle(row, center, step, spawn, radius)
        vertices = []
        for index, xy in enumerate(grid):
            radial = offsets[index] if offsets is not None else None
            path = rays = matches = None
            if distances:
                if xy is None:
                    rays = list(_rays(index, points, distances, grid, step, box, radial))
                    matches = sum(ray["fit"] is not None for ray in rays)
                else:
                    corner = Corner.read(xy, distances[index], points[index][2], item, index)
                    corners.append(corner)
                    path = corner.evidence
            vertices.append(dict(point_index=index, node=list(xy) if xy is not None else None,
                                 in_named_square=_inside(row, xy, rotation) if xy is not None and rotation is not None else None,
                                 radius_error=radial, path=path, rays=rays, matching_rays=matches))
        record.update(vertices=vertices, circle=circle, mean_error=diff,
                      point_mean_f32=mean, matches_point_mean_f32=same)
    _link(corners)
    return frame
