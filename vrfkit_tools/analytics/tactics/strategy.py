"""Classify round strategies from attack movement and objective evidence."""

from __future__ import annotations

import math
from collections import Counter, defaultdict
from itertools import combinations
from statistics import median

from .model import _clock, _enemy, _first, _id, _match, _number, _poses, _token
from .spike import _releases


def _frames(r):
    moves = r.by["movementtick"]
    if not any(e.until > e.t for e in moves):
        return
    end = r.end if r.end is not None else max(e.until for e in moves)
    times = {r.start, end, *(s.t for s in r.by["plant"])}
    for e in moves:
        times.update((e.t, min(end, e.until, r.limit(e))))
    times = sorted(times)
    for (t, poses), stop in zip(_poses(r, times), times[1:]):
        attackers = [e for e in poses.values() if r.teams.get(e.a) == r.attack]
        # A point observation never proves the entire following interval.
        yield t, stop, [e for e in attackers if e.until >= stop]


def _site(e):
    return _id(e.data.get("site"))


def _lane(e):
    return _id(_first(e.data, "lane", "gate"))


def _dispersion(group):
    points = [m.xyz for m in group if m.xyz]
    if len(points) != len(group) or not points:
        return None, None
    center = tuple(sum(axis) / len(points) for axis in zip(*points))
    return center, math.sqrt(sum(math.dist(center, p) ** 2 for p in points) / len(points))


def _entries(r, moves, frames):
    entries = []
    inside = {}
    for e in moves:
        site = _site(e)
        if site is not None and (
            e.kind == "entry"
            or e.data.get("entry") is True
            or e.data.get("inside") is True
            and inside.get(e.a) != site
        ):
            entries.append(e)
        inside[e.a] = site if e.data.get("inside") else None
    for e in entries:
        group = {}
        for other in entries:
            if e.t <= other.t <= e.t + 5000 and other.segment == e.segment and _site(other) == _site(e):
                group.setdefault(other.a, other)
        if len(group) < 3:
            continue
        plant = any(p.t >= e.t and _site(p) == _site(e) for p in r.by["plant"])
        sustained = 0
        for lo, hi, poses in frames:
            if lo >= e.t and sum(_site(m) == _site(e) and m.data.get("inside") is True for m in poses) >= 2:
                sustained += hi - lo
                if sustained >= 1000:
                    break
            else:
                sustained = 0
        if plant or sustained >= 1000:
            yield e, list(group.values())


def _approach_gain(moves, entrant, since):
    end = _number(entrant.data.get("distance_cm"))
    if end is None:
        return None
    for m in moves:
        if (
            m.a == entrant.a
            and m.life == entrant.life
            and m.segment == entrant.segment
            and (since <= m.t < entrant.t and _site(m) == _site(entrant))
        ):
            start = _number(m.data.get("distance_cm"))
            if start is not None:
                return start - end
    return None


def _rotation(r, frames, moves, entry, group, casts):
    pressure = Counter()
    for lo, hi, poses in frames:
        if not entry.t - 30000 <= lo < entry.t:
            continue
        sites = Counter(_site(e) for e in poses if _site(e) is not None and _site(e) != _site(entry))
        for site in set(pressure) | set(sites):
            pressure[site] = pressure[site] + hi - lo if sites[site] >= 2 else 0
            if pressure[site] < 2000 or any(_site(p) == site for p in r.by["plant"]):
                continue
            utility = sum(_site(c) == site and hi - 5000 <= c.t <= hi for c in casts)
            if utility < 2 and not any(
                _site(e) == site and hi - 5000 <= e.t <= hi and e.kind == "plantcancel"
                for e, _, _ in _releases(r)
            ):
                continue
            advancing = [e for e in group if (_approach_gain(moves, e, max(lo, e.t - 20000)) or 0) >= 1500]
            if len(advancing) >= 3 and any(e.data.get("carrier") is True for e in advancing):
                return True
    return False


def _quiet(r, frames, entry, casts):
    if r.meta.get("cues_complete") is not True:
        return False
    speed = _number(r.meta.get("quiet_speed_cm_s"))
    if not speed or speed < 0:
        return False
    anchor = min(
        [entry.t]
        + [
            s.t
            for s in _enemy(r, "spotting")
            if r.teams[s.a] == r.attack and _token(s.data.get("edge")) == "rising"
        ]
    )
    start = anchor - 8000
    if start < r.start or any(
        start <= e.t < anchor
        and r.teams.get(e.a) == r.attack
        and (e.kind != "footstep" or e.data.get("loud") is True)
        for e in casts + r.by["shot"] + r.by["footstep"]
    ):
        return False
    occupied, quiet, total = Counter(), Counter(), Counter()
    for lo, hi, poses in frames:
        dt = min(hi, anchor) - max(lo, start)
        if dt <= 0:
            continue
        counts = Counter(_lane(e) for e in poses if _lane(e) is not None)
        for lane, n in counts.items():
            if n >= 3:
                occupied[lane] += dt
                total[lane] += dt * n
                quiet[lane] += dt * sum(
                    _lane(e) == lane
                    and _number(e.data.get("speed_cm_s")) is not None
                    and 0 <= e.data["speed_cm_s"] <= speed
                    for e in poses
                )
    return any(ms >= 3000 and quiet[k] >= 0.75 * total[k] for k, ms in occupied.items())


def _post_plant(r, frames):
    if not r.by["plant"] or r.meta.get("chase_coverage") is not True:
        return False
    plant = r.by["plant"][0]
    observed = outside = total = 0
    held = Counter()
    defended = False
    for lo, hi, poses in frames:
        if lo < plant.t or not poses:
            held.clear()
            continue
        dt = hi - lo
        observed += dt
        total += dt * len(poses)
        held = Counter({pid: ms for pid, ms in held.items() if any(e.a == pid for e in poses)})
        for e in poses:
            if e.data.get("deep_chase") is True:
                return False
            line = e.data.get("spike_los") is True
            if e.data.get("inside") is False and (line or e.data.get("defend_path") is True):
                outside += dt
            held[e.a] = held[e.a] + dt if line and e.data.get("stationary") is True else 0
            tap = any(d.t <= lo <= d.t + 2500 for d in r.by["defusestart"])
            late = _clock(e.data.get("remaining_ms")) if "remaining_ms" in e.data else None
            if (
                line
                and (tap or late is not None and late <= 8000)
                and (held[e.a] >= 2000 or e.data.get("reentry") is True)
            ):
                defended = True
    return observed >= 8000 and outside >= 0.6 * total and defended


def classify_round_strategies(match_data) -> dict:
    """Classify attack rounds with explicit evidence and an independent post-plant tag.

    A normalized Entry means a site gate crossing. Movement intervals assert
    continuous presence, with inside, lane, distance_cm and speed_cm_s as
    available. Cast.site asserts a footprint. Independent gate IDs certify a
    split. Quiet play needs cues_complete and quiet_speed_cm_s. A stationary
    spike_los hold or reentry needs chase_coverage. Confidence describes
    evidence quality only, never a fitted probability.
    """
    rows = []
    for r in _match(match_data).rounds:
        tags, reasons = [], []
        moves = sorted(
            [
                e
                for e in r.by["movementtick"] + r.by["entry"]
                if r.attack is not None and r.teams.get(e.a) == r.attack and _site(e) is not None
            ],
            key=lambda e: e.t,
        )
        casts = [e for e in r.by["abilitycast"] if r.attack is not None and r.teams.get(e.a) == r.attack]
        frames = list(_frames(r)) if r.attack is not None and not r.cuts else []
        executes = list(_entries(r, moves, frames)) if not r.cuts else []
        spread = 0
        centroid_motion = 0.0
        last = None
        for lo, hi, poses in frames:
            center, dispersion = _dispersion(poses)
            lineup = {(p.a, p.life) for p in poses}
            if center and last and last[0] == lineup:
                centroid_motion += math.dist(center, last[1])
            last = (lineup, center) if center else None
            if dispersion and dispersion >= 1200 and len({_lane(p) for p in poses} - {None}) >= 3:
                spread += max(0, min(hi, r.start + 25000) - lo)
        entry_ms, entrants = None, 0
        if executes:
            entry, group = executes[0]
            for later, candidates in executes:
                if _rotation(r, frames, moves, later, candidates, casts):
                    tags.append("fake_rotate")
                    reasons.append("pressure_then_carrier_rotation")
                    entry, group = later, candidates
                    break
            entry_ms, entrants = entry.t - r.start, len(group)
            gates = defaultdict(list)
            for e in group:
                gate = _id(e.data.get("gate"))
                if gate is not None:
                    gates[gate].append(e.t)
            if any(
                abs(min(a) - min(b)) <= 4000
                for a, b in combinations(gates.values(), 2)
                if len(a) >= 2 and len(b) >= 2
            ):
                tags.append("split_execute")
                reasons.append("two_independent_gate_pairs")
            remaining = _clock(entry.data.get("remaining_ms"))
            if spread >= 12000 and (entry_ms >= 55000 or remaining is not None and remaining <= 30000):
                tags.append("default_late_hit")
                reasons.append("early_dispersion_late_convergence")
            gains = [_approach_gain(moves, e, entry.t - 8000) for e in group]
            shared = any(
                entry.t - 5000 <= lo < entry.t
                and max(
                    Counter(
                        _lane(p) for p in poses if _lane(p) is not None and _site(p) == _site(entry)
                    ).values(),
                    default=0,
                )
                >= 3
                for lo, _, poses in frames
            )
            if entry_ms <= 20000 and entrants >= 4 and shared and None not in gains and median(gains) >= 1200:
                tags.append("fast_rush")
                reasons.append("early_group_distance_gain")
            if _quiet(r, frames, entry, casts):
                tags.append("contact_play")
                reasons.append("quiet_group_approach")
        if _post_plant(r, frames):
            tags.append("post_plant_play_time")
            reasons.append("outside_defense_with_objective_cue")
        if not tags:
            reasons.append(
                "unknown_attack_side"
                if r.attack is None
                else "discontinuous_clock"
                if r.cuts
                else "insufficient_evidence"
            )
        rows.append(
            {
                "round": r.number,
                "strategy": tags[0] if tags else "unknown",
                "tags": tags,
                "reasons": reasons,
                "confidence": "rule_supported" if tags else "unknown",
                "execute_ms": entry_ms,
                "entrants": entrants,
                "attack_casts": len(casts),
                "spread_ms": spread,
                "centroid_motion_cm": centroid_motion if frames else None,
            }
        )
    return {"rounds": rows}
