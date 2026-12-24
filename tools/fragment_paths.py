"""Evidence for travel distances at ground grid corners.

A step count tests arithmetic only. A witnessed path additionally requires
a sequence of emitted neighboring corners with matching distance increments.
Paths are retrospective XY comparisons. They can span different heights.
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass
import math

DIAGONAL = math.sqrt(2)
EPSILON = 1e-5
MAX_STEPS = 64
LOCATOR = ("physical_row_ordinal", "entry_index", "item_index", "point_index")


def _remaining(axis, diagonals):
    # After b diagonals each coordinate belongs to -b, -b+2, ..., b.
    # Any remaining displacement must come from axis-aligned steps.
    a = abs(axis)
    return a - diagonals if a > diagonals else (diagonals - a) % 2


def counts(x, y, cost):
    """Unique [straight, diagonal] within a bounded search, or None."""
    if not 0 <= cost <= MAX_STEPS * DIAGONAL + EPSILON:
        return None
    result = None
    for b in range(min(MAX_STEPS, int((cost + EPSILON) / DIAGONAL)) + 1):
        axis = cost - b * DIAGONAL
        a = round(axis)
        if a < 0 or a + b > MAX_STEPS or abs(axis - a) > EPSILON:
            continue
        spare = a - _remaining(x, b) - _remaining(y, b)
        if spare >= 0 and spare % 2 == 0:
            if result is not None:
                return None
            result = [a, b]
    return result


@dataclass
class Point:
    xy: tuple
    distance: float
    height: float
    address: tuple
    report: dict


class GridPaths:
    def __init__(self):
        self.points = []

    def add(self, xy, distance, height, item, index):
        x, y = xy
        a, b = sorted((abs(x), abs(y)))
        direct = b - a + a * DIAGONAL
        record = {
            "octile_cost": direct, "octile_match": abs(distance - direct) <= EPSILON,
            "step_counts": counts(x, y, distance),
            "origin_path": xy == (0, 0) and distance == 0,
            "candidate_writes": 0, "one_predecessor": None,
        }
        address = (*(item[k] for k in LOCATOR[:-1]), index)
        self.points.append(Point(xy, distance, height, address, record))
        return record

    def link(self):
        """Link to reachable cheaper points, ordering witnesses by wire address."""
        reached = defaultdict(list)
        for p in sorted(self.points, key=lambda q: q.distance):
            x, y = p.xy
            if not p.report["origin_path"]:
                parents = []
                for dx in (-1, 0, 1):
                    for dy in (-1, 0, 1):
                        if not dx and not dy:
                            continue
                        step = DIAGONAL if dx and dy else 1
                        for q in reached.get((x + dx, y + dy), ()):
                            if abs(q.distance + step - p.distance) <= EPSILON:
                                parents.append(q)
                if not parents:
                    continue
                first = min(parents, key=lambda q: q.address)
                p.report.update(origin_path=True, candidate_writes=len(parents), one_predecessor={
                    **dict(zip(LOCATOR, first.address)),
                    "later_write": first.address[:3] > p.address[:3],
                    "height_difference": p.height - first.height,
                })
            reached[p.xy].append(p)
