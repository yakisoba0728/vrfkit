"""Group simultaneous pressure and measure shared visibility and firing angles."""

from __future__ import annotations

from collections import Counter, defaultdict
from itertools import combinations

from .model import (
    _MAX_MS,
    _angle,
    _clock,
    _direction,
    _enemy,
    _hits,
    _link,
    _match,
    _positive,
    _rate,
    _sights,
    _unique,
)


def _duo(r, left, right, sights, poses, window):
    lo, hi = sorted((left.t, right.t))
    intervals = []
    for shot in (left, right):
        intervals.append([e for e in sights[shot.pair] if e.t <= lo and min(e.until, r.limit(e)) > hi])
    overlap = 0
    swing = False
    for a in intervals[0]:
        for b in intervals[1]:
            overlap = max(overlap, min(a.until, b.until, r.limit(a), r.limit(b)) - max(a.t, b.t))
            swing |= abs(a.t - b.t) + a.error + b.error < window and all(
                (_clock(s.data.get("hidden_ms")) or 0) >= 300 for s in (a, b)
            )
    p, q, v = (poses.get((hi, pid)) for pid in (left.a, right.a, left.b))
    angle = _angle(_direction(v, p), _direction(v, q)) if p and q and v else None
    return {
        "actors": sorted((left.a, right.a)),
        "overlap_ms": overlap or None,
        "paired_swing": swing if overlap else None,
        "angle_deg": angle,
        "angular_crossfire": angle >= 35 if angle is not None and overlap else None,
    }


def _swing_pairs(r, sights, window):
    # Sight onset and firing coordination are independent observations.
    by_target = defaultdict(list)
    for intervals in sights.values():
        for e in intervals:
            if (_clock(e.data.get("hidden_ms")) or 0) >= 300:
                by_target[e.segment, e.b, e.other, r.teams[e.a]].append(e)
    pairs = Counter()
    for intervals in by_target.values():
        active = {}
        for e in sorted(intervals, key=lambda s: s.t):
            for other, previous in active.items():
                if other == e.a or e.t - previous.t + e.error + previous.error >= window:
                    continue
                if min(previous.until, r.limit(previous), e.until, r.limit(e)) > e.t:
                    pairs[tuple(sorted((e.a, other)))] += 1
            active[e.a] = e
    return pairs


def _pressure_groups(r, events, window):
    """One maximal simultaneous subset per continuous exchange.

    For each possible final shot, the latest witness per teammate gives
    the shortest span with that membership. Never extend a group transitively.
    """
    active = {}
    best = None
    previous = None
    for e in sorted(events, key=lambda s: s.t):
        if previous is not None and e.t - previous >= window:
            if best:
                yield best[1]
            active.clear()
            best = None
        previous = e.t
        active[e.a] = e
        members = [
            s
            for s in active.values()
            if e.t - s.t + s.error + e.error < window and r.stops.get((s.a, s.life), _MAX_MS + 1) > e.t
        ]
        if len(members) < 2:
            continue
        members.sort(key=lambda s: (s.t, s.a))
        if max(s.t + s.error for s in members) - min(s.t - s.error for s in members) >= window:
            continue
        rank = (-len(members), e.t - members[0].t, members[0].t)
        if best is None or rank < best[0]:
            best = rank, members
    if best:
        yield best[1]


def analyze_crossfires(match_data, *, window_ms: int = 400) -> dict:
    """Group simultaneous directed shots or independent hits, strictly below window_ms.

    Each exchange retains its largest, tightest group. A proxy group can exist
    without LOS. Kill rate is per group with observed death or full 1 s follow-up
    on the round clock. A target death contributes at most once.
    """
    _positive(window_ms)
    groups, pairs = [], Counter()
    for r in _match(match_data).rounds:
        sights, witnesses = defaultdict(list), defaultdict(list)
        for s in _sights(r):
            sights[s.pair].append(s)
        pairs.update(_swing_pairs(r, sights, window_ms))
        shots, hits = _enemy(r, "shot"), _hits(r)
        times = {e.t for e in shots + hits}
        poses = {(e.t, e.a): e.xyz for e in r.by["movementtick"] if e.t in times}
        shot_index = _unique(shots)
        for e in shots + hits:
            if e.kind == "damage" and _link(shot_index, e, "shot_key"):
                continue
            witnesses[e.segment, e.b, e.other, r.teams[e.a]].append(e)
        for (seg, victim, life, _), events in witnesses.items():
            death = next(
                (k for k in _enemy(r, "kill") if (k.segment, k.b, k.other) == (seg, victim, life)), None
            )
            local = []
            for members in _pressure_groups(r, events, window_ms):
                first, last = members[0], members[-1].t
                duos = [_duo(r, a, b, sights, poses, window_ms) for a, b in combinations(members, 2)]
                overlap = all(
                    any(s.t <= first.t and min(s.until, r.limit(s)) > last for s in sights[e.pair])
                    for e in members
                )
                complete = (
                    r.end is not None
                    and min(r.end, r.cuts.get(seg, _MAX_MS), r.stops.get((victim, life), _MAX_MS))
                    > last + 1000
                )
                actors = sorted(e.a for e in members)
                contributors = sorted(
                    {
                        h.a
                        for h in hits
                        if h.a in actors
                        and h.b == victim
                        and h.other == life
                        and h.segment == seg
                        and first.t <= h.t <= last + 150
                    }
                )
                local.append(
                    {
                        "round": r.number,
                        "target": victim,
                        "actors": actors,
                        "hit_actors": contributors,
                        "start_ms": first.t,
                        "end_ms": last,
                        "span_ms": last - first.t,
                        "tier": "los_cofire"
                        if overlap and all(e.kind == "shot" for e in members)
                        else "cofire_proxy",
                        "duos": duos,
                        "killed": False if complete else None,
                    }
                )
            if local and death:
                for g in local:
                    g["killed"] = False
                if death.a in local[-1]["actors"] and 0 <= death.t - local[-1]["end_ms"] <= 1000:
                    local[-1]["killed"] = True
            groups.extend(local)
    known = [g["killed"] for g in groups if g["killed"] is not None]
    return {
        "window_ms": window_ms,
        "groups": groups,
        "eligible": len(known),
        "kill_rate": _rate(sum(known), len(known)),
        "swing_pairs": [{"actors": list(pair), "count": n} for pair, n in sorted(pairs.items())],
    }
