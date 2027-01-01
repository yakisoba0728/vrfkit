"""Pair Spike attempts with releases and look for observed responses."""

from __future__ import annotations

from .model import (
    _MAX_MS,
    _clock,
    _enemy,
    _first,
    _hits,
    _id,
    _match,
    _number,
    _positive,
    _sights,
    _token,
)


def _attempt(e):
    return (e.segment, e.a, e.life, _id(e.data.get("bomb")), _id(e.data.get("attempt")))


def _releases(r):
    terminals = r.by["plant"] + r.by["defuse"] + r.by["explosion"] + r.by["checkpoint"]
    starts = sorted(r.by["plantstart"] + r.by["defusestart"], key=lambda e: e.t)
    closed = {}
    for e in sorted(r.by["plantcancel"] + r.by["defusestop"], key=lambda e: e.t):
        start_kind = "plantstart" if e.kind == "plantcancel" else "defusestart"
        key = _attempt(e)
        prior = [
            s
            for s in starts
            if closed.get(key, -1) < s.t < e.t and s.kind == start_kind and _attempt(s) == key
        ]
        closed[key] = e.t
        reason = _token(_first(e.data, "outcome", "reason"))
        if not e.a or reason not in ("", "voluntary", "released", "cancel", "cancelled", "canceled", "stop"):
            continue
        if e.data.get("voluntary") is False or e.data.get("completed") is True or r.limit(e) <= e.t:
            continue
        if len(prior) != 1 or any(prior[0].t < s.t <= e.t for s in starts):
            continue
        if any(
            prior[0].t <= t.t <= e.t
            or (_id(e.data.get("attempt")) is not None and _attempt(t) == _attempt(e))
            for t in terminals
        ):
            continue
        clip = min((s.t for s in starts + terminals if s.t > e.t), default=_MAX_MS + 1)
        yield e, prior[0], min(clip, r.limit(e))


def _responder(r, release, kill, opponent, partner):
    if any(
        e.a in (opponent, partner)
        and {e.a, e.b} == {opponent, partner}
        and release.t - 500 <= e.t < release.t
        for e in r.by["shot"] + _hits(r)
    ):
        return None
    # A normalized Peek/Rotation asserts the verified motion and visibility
    # predicates. Raw LOS needs an explicit cover crossing as well.
    life = kill.life if kill.a == opponent else kill.other
    candidates = [
        e.t
        for k in ("peek", "rotation", "los")
        for e in r.by[k]
        if e.a == opponent
        and e.life == life
        and e.segment == release.segment
        and release.t + release.error < e.t - e.error
        and e.t + e.error <= kill.t - kill.error
        and e.data.get("verified", True) is True
        and (e.b in (release.a, partner) or k == "rotation" and e.b is None)
        and (
            k != "los"
            or (e.data.get("crossed_cover") is True and (_clock(e.data.get("hidden_ms")) or 0) >= 300)
        )
    ]
    distances = {
        m.t: _number(m.data.get("objective_distance_cm"))
        for m in r.by["movementtick"]
        if m.a == opponent
        and m.life == life
        and m.segment == release.segment
        and release.t - 500 <= m.t <= kill.t
        and m.data.get("stable_topology") is True
    }
    for t, d in distances.items():
        before, after = distances.get(t - 500), distances.get(t + 500)
        if t > release.t and None not in (before, d, after) and before - d < 100 and d - after >= 200:
            candidates.append(t)
    return min(candidates, default=None)


def analyze_spike_baits(match_data, *, window_ms: int = 2500) -> dict:
    """Associate paired releases with verified peeks or rotations in (0,window].

    A covering ally needs independent LOS and directed fire near the objective.
    Punished means the responder killed the releasing player. A timed kill
    without response evidence is retained as unknown.
    """
    _positive(window_ms)
    results = []
    for r in _match(match_data).rounds:
        claimed = set()
        for e, start, clip in reversed(list(_releases(r))):
            outcome = "censored" if clip <= e.t + window_ms or r.end is None else "unattributed"
            row = {
                "round": r.number,
                "actor": e.a,
                "time_ms": e.t,
                "duration_ms": e.t - start.t,
                "action": "plant_cancel" if e.kind == "plantcancel" else "defuse_stop",
                "outcome": outcome,
                "kill_delay_ms": None,
                "response_delay_ms": None,
                "credit": None,
            }
            for k in _enemy(r, "kill"):
                if id(k) in claimed or not e.t < k.t <= e.t + window_ms or k.segment != e.segment:
                    continue
                if k.t - e.t + k.error + e.error > window_ms:
                    row["outcome"] = "unknown"
                    continue
                punished = k.b == e.a and k.other == e.life
                if k.t >= clip and not (punished and k.t == clip and r.live(k.t)):
                    continue
                if not punished and not r.allies(k.a, e.a):
                    continue
                opponent, partner = (k.a, k.b) if punished else (k.b, k.a)
                onset = _responder(r, e, k, opponent, partner)
                if onset is None:
                    row["outcome"] = "unknown"
                    continue
                if partner != e.a and not any(
                    s.pair == k.pair
                    and onset <= s.t <= k.t
                    and _number(s.data.get("objective_distance_cm")) is not None
                    and 0 <= s.data["objective_distance_cm"] <= 1500
                    and any(v.pair == k.pair and v.t <= s.t < v.until for v in _sights(r))
                    for s in r.by["shot"] + _hits(r)
                ):
                    continue
                claimed.add(id(k))
                row.update(
                    outcome="punished" if punished else "successful",
                    credit="responder" if punished else "tapper" if partner == e.a else "cover",
                    kill_delay_ms=k.t - e.t,
                    response_delay_ms=onset - e.t,
                )
                break
            results.append(row)
    results.sort(key=lambda x: (x["round"], x["time_ms"]))
    return {
        "releases": results,
        "successful": sum(x["outcome"] == "successful" for x in results),
        "punished": sum(x["outcome"] == "punished" for x in results),
    }
