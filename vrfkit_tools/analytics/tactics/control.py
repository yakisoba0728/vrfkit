"""Estimate map control from occupied cells or bounded travel times."""

from __future__ import annotations

import heapq
import math
from collections import Counter, defaultdict
from collections.abc import Mapping

from .model import _MAX_MS, _action, _clock, _id, _match, _number, _poses, _positive, _rows


def _graph(geometry):
    areas, edges, changes = {}, defaultdict(list), set()
    if not isinstance(geometry, Mapping) or geometry.get("validated") is not True:
        return None
    for row in _rows(geometry.get("cells")):
        cell, area = _id(row.get("id")), _number(row.get("area", 1))
        if cell is None or cell in areas or not area or area < 0 or len(areas) >= 32768:
            raise ValueError("invalid control cell")
        areas[cell] = area
    for i, edge in enumerate(_rows(geometry.get("edges"))):
        a, b = _id(edge.get("from")), _id(edge.get("to"))
        cost = _number(edge.get("travel_ms"))
        start, end = _clock(edge.get("start_ms", 0)), _clock(edge.get("end_ms", _MAX_MS))
        if (
            a not in areas
            or b not in areas
            or cost is None
            or cost < 0
            or start is None
            or end is None
            or end <= start
            or i >= 262144
        ):
            raise ValueError("invalid control edge")
        edges[a].append((b, cost, start, end, edge.get("uncertain") is True))
        changes.update((start, end))
    return (areas, edges, changes) if areas else None


def _travel(edges, origins, t, optimistic):
    costs, heap = {}, []
    for cell, offset in origins:
        if offset < costs.get(cell, math.inf):
            costs[cell] = offset
            heapq.heappush(heap, (offset, len(heap), cell))
    seq = len(heap)
    while heap:
        cost, _, cell = heapq.heappop(heap)
        if costs[cell] < cost:
            continue
        for other, duration, start, end, uncertain in edges.get(cell, ()):
            if not start <= t < end or uncertain and not optimistic:
                continue
            new = cost + duration
            if new <= 4350 and new < costs.get(other, math.inf):
                costs[other] = new
                seq += 1
                heapq.heappush(heap, (new, seq, other))
    return costs


def _owner(a, b):
    if min(a, b) > 4000:
        return "neutral"
    if a + 350 < b:
        return "attack"
    if b + 350 < a:
        return "defense"
    return "contested"


def _cell(e, size):
    cell = _id(e.data.get("cell"))
    if cell is not None:
        return cell
    point = e.xyz
    if point:
        x, y, z = point
        return (math.floor(x / size), math.floor(y / size), _id(e.data.get("floor", math.floor(z / size))))
    return None


def _shares(r, poses, alive, graph, size, t):
    if r.attack is None or r.attack not in r.teams.values():
        return {"unknown": 1}
    weights = Counter()
    if not graph:
        occupied = defaultdict(set)
        for a, e in poses.items():
            cell = _cell(e, size)
            if cell is not None and a in r.teams:
                occupied[cell].add(r.teams[a] == r.attack)
        for sides in occupied.values():
            weights["contested" if len(sides) > 1 else "attack" if True in sides else "defense"] += 1
    else:
        if len(set(r.teams.values())) != 2:
            return {"unknown": 1}
        areas, edges, _ = graph
        origins = {True: [], False: []}
        for a in alive:
            if a not in poses or _id(poses[a].data.get("cell")) not in areas:
                return {"unknown": 1}
            e = poses[a]
            offset = _number(e.data.get("entry_ms", 0))
            if offset is None or offset < 0:
                return {"unknown": 1}
            origins[r.teams[a] == r.attack].append((e.data["cell"], offset))
        fast_a, slow_a, fast_b, slow_b = [
            _travel(edges, origins[team], t, optimistic)
            for team in (True, False)
            for optimistic in (True, False)
        ]
        for cell, w in areas.items():
            owners = {
                _owner(a.get(cell, math.inf), b.get(cell, math.inf))
                for a in (fast_a, slow_a)
                for b in (fast_b, slow_b)
            }
            weights[owners.pop() if len(owners) == 1 else "unknown"] += w
    return weights or {"unknown": 1}


def _control(r, graph, interval, size):
    moves = r.by["movementtick"]
    samples, swings = [], []
    row = {
        "round": r.number,
        "samples": samples,
        "swings": swings,
        "time_weighted_pct": None,
        "mode": "travel_voronoi" if graph else "observed_presence",
    }
    if not moves:
        return row
    end = r.end if r.end is not None else max(max(e.t + 1, e.until) for e in moves)
    if (end - r.start + interval - 1) // interval > 65536:
        raise ValueError("control sample limit exceeded")
    times = set(range(r.start, end, interval))
    if graph:
        times.update(t for t in graph[2] if r.live(t) and t < end)
        if len(times) * (len(graph[0]) + sum(map(len, graph[1].values()))) > 20_000_000:
            raise ValueError("control graph work limit exceeded")
    changes = sorted(r.by["boundary"] + r.by["kill"], key=lambda e: e.t)
    alive, previous, offset = set(r.teams), None, 0
    for t, poses in _poses(r, sorted(times)):
        while offset < len(changes) and changes[offset].t <= t:
            e = changes[offset]
            action = _action(e) or e.kind
            if e.kind == "kill":
                alive.discard(e.b)
            elif action in ("death", "leave", "disconnect"):
                alive.discard(e.a)
            elif action in ("revive", "spawn", "join", "reconnect") and e.a in r.teams:
                alive.add(e.a)
            offset += 1
        weights = _shares(r, poses, alive, graph, size, t)
        total = sum(weights.values())
        sample = {
            k + "_pct": 100 * weights.get(k, 0) / total
            for k in ("attack", "defense", "neutral", "contested", "unknown")
        }
        sample.update(time_ms=t, observed=len(poses))
        samples.append(sample)
        if previous and not sample["unknown_pct"] and not previous["unknown_pct"]:
            delta = sample["attack_pct"] - previous["attack_pct"]
            defense = sample["defense_pct"] - previous["defense_pct"]
            if delta or defense:
                swings.append({"time_ms": t, "attack_delta_pp": delta, "defense_delta_pp": defense})
        previous = sample
    if samples and r.end is not None:
        # The last bucket and buckets clipped by topology changes are shorter.
        totals = Counter()
        for s, stop in zip(samples, [s["time_ms"] for s in samples[1:]] + [end]):
            for key, value in s.items():
                if key.endswith("_pct"):
                    totals[key[:-4]] += value * (stop - s["time_ms"])
        row["time_weighted_pct"] = {k: v / (end - r.start) for k, v in totals.items()}
    return row


def analyze_map_control(match_data, *, sample_ms: int = 250, cell_cm: int = 500) -> dict:
    """Sample presence or area-weighted travel Voronoi with a 4 s horizon.

    Without geometry the denominator is observed occupied cells only. Point
    samples expire immediately unless an explicit end_ms/duration_ms is supplied.
    Validated geometry supplies cells [{id, area}] and directed edges with
    from, to, travel_ms and optional start_ms, end_ms or uncertain. Poses must
    supply cell, optionally entry_ms. Graph coverage needs all living positions.
    Both extreme travel bounds must agree for ownership. Swings are percentage
    point changes between adjacent known observations. Time-weighted shares
    approximate the round with piecewise-constant samples, including unknown.
    """
    _positive(sample_ms)
    _positive(cell_cm)
    match = _match(match_data)
    graph = _graph(match.geometry)
    return {
        "sample_ms": sample_ms,
        "cell_cm": cell_cm if not graph else None,
        "rounds": [_control(r, graph, sample_ms, cell_cm) for r in match.rounds],
    }
