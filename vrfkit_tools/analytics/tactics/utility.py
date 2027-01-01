"""Credit observed effects and measure turns away from incoming flashes."""

from __future__ import annotations

import math
from statistics import median

from .model import (
    _ASSISTS,
    _MAX_MS,
    _angle,
    _clock,
    _direction,
    _enemy,
    _first,
    _hits,
    _id,
    _link,
    _match,
    _number,
    _point,
    _token,
    _unique,
)


def _effect_kind(e):
    for key in ("effect_type", "status", "type", "effect"):
        tag = _token(e.data.get(key))
        if tag in _ASSISTS or tag == "smoke":
            return tag
    return e.kind


def _effects(r):
    """Collapse repeated writes for a single source, effect and recipient life."""
    windows = {}
    for e in sorted(
        (e for k in ("status", "visioneffect", "smoke", *_ASSISTS) for e in r.by[k]), key=lambda e: e.t
    ):
        kind = _effect_kind(e)
        instance = _id(_first(e.data, "effect_id", "instance"))
        if instance is None and _token(e.data.get("effect")) != kind:
            instance = _id(e.data.get("effect"))
        key = (e.segment, e.a, e.b, e.other, kind, instance if instance is not None else e.t)
        phase = _token(_first(e.data, "phase", "transition", "action"))
        if phase in ("cast", "pop", "instant"):
            continue
        if phase in ("end", "remove", "expire"):
            if key in windows:
                windows[key][1] = e.t
            continue
        if kind not in _ASSISTS and kind != "smoke":
            continue
        if key not in windows:
            if phase == "update":
                continue
            windows[key] = [e, e.until]
        else:
            windows[key][1] = max(windows[key][1], e.until)
    for (*_, kind, instance), (e, end) in windows.items():
        end = min(end, r.cuts.get(e.segment, _MAX_MS + 1))
        if end > e.t:
            yield kind, e, end


def _smoke_length(shot, volumes):
    if not shot or not volumes:
        return None
    origin = _point(shot.data.get("origin"))
    target = _point(_first(shot.data, "target_position", "impact_location"))
    if not origin or not target or origin == target:
        return None
    delta = _direction(origin, target)
    a = sum(x * x for x in delta)
    spans = []
    valid = False
    for e in volumes:
        center = _point(e.data.get("center")) or e.xyz
        radius = _number(e.data.get("radius_cm"))
        if not center or not radius or radius < 0 or e.data.get("shape", "sphere") != "sphere":
            continue
        valid = True
        q = _direction(center, origin)
        b = sum(x * y for x, y in zip(q, delta))
        disc = b * b - a * (sum(x * x for x in q) - radius * radius)
        if disc > 0:
            root = math.sqrt(disc)
            lo, hi = max(0, (-b - root) / a), min(1, (-b + root) / a)
            if lo < hi:
                spans.append((lo, hi))
    length = right = 0
    for lo, hi in sorted(spans):
        length += max(0, hi - max(lo, right))
        right = max(hi, right)
    return length * math.sqrt(a) if valid else None


def _turns(r):
    for pop in _enemy(r, "flashpop") + [
        e
        for e in _enemy(r, "visioneffect")
        if _token(e.data.get("phase")) == "pop" and _token(_first(e.data, "effect_type", "effect")) == "flash"
    ]:
        angles = []
        for m in r.by["movementtick"]:
            if (m.segment, m.a, m.life) != (pop.segment, pop.b, pop.other) or not -300 <= m.t - pop.t <= 600:
                continue
            theta = _number(m.data.get("flash_angle_deg"))
            yaw, pitch = _number(m.data.get("yaw")), _number(m.data.get("pitch", 0))
            if theta is None and pop.xyz and m.xyz and yaw is not None and pitch is not None:
                y, p = math.radians(yaw), math.radians(pitch)
                view = (math.cos(p) * math.cos(y), math.cos(p) * math.sin(y), math.sin(p))
                theta = _angle(view, _direction(m.xyz, pop.xyz))
            if theta is not None and 0 <= theta <= 180:
                angles.append((m.t - pop.t, theta))
        baseline = [x for t, x in angles if -300 <= t < -200]
        onset = [x for t, x in angles if t == 0]
        before = [x for t, x in angles if -250 <= t < 0]
        lag = next((t for t, x in angles if t > 0 and x <= 60), None)
        if not (
            baseline
            and before
            and len(onset) == 1
            and median(baseline) <= 45
            and onset[0] >= 100
            and onset[0] - min(before) >= 60
            and lag is not None
        ):
            continue
        duration, facing = _clock(pop.data.get("observed_ms")), _clock(pop.data.get("baseline_ms"))
        reduction = 1 - duration / facing if facing and duration is not None else None
        verified = all(pop.data.get(k) is True for k in ("exposed", "stable_pose", "uninterrupted"))
        dodge = verified and (
            reduction is not None
            and reduction >= 0.75
            or duration in (None, 0)
            and pop.data.get("no_effect") is True
            and pop.data.get("capture_complete") is True
        )
        yield {
            "round": r.number,
            "actor": pop.b,
            "time_ms": pop.t,
            "return_ms": lag,
            "turn_deg": onset[0] - min(before),
            "reduction": reduction,
            "tier": "anti_flash_dodge" if dodge else "turn_away",
        }


def analyze_utility_assists(match_data) -> dict:
    """Associate active effects with kills, sharing credit across distinct allies.

    Status and VisionEffect accept effect_type, effect_id and duration_ms or
    end_ms. Reveal requires verified=True at the linked shot. Fatal damage
    anchors other effects where possible, otherwise kill time is a proxy.
    Spherical smoke uses the directed shot origin and target_position.
    FlashPop.exposed must incorporate range, cover, cone and immunity checks.
    """
    rows, turns = [], []
    for r in _match(match_data).rounds:
        effects = list(_effects(r))
        shots, hits = _unique(_enemy(r, "shot")), _unique(_hits(r))
        for k in _enemy(r, "kill"):
            fatal = _link(hits, k, "fatal_damage_key")
            shot = _link(shots, fatal or k, "shot_key")
            anchor = fatal or k
            links, smoke = {}, []
            for kind, e, end in effects:
                if e.segment != k.segment:
                    continue
                if kind == "smoke":
                    if shot and e.t <= shot.t < end:
                        smoke.append(e)
                    continue
                if e.b != k.b or e.other != k.other or e.a == k.a or not r.allies(e.a, k.a):
                    continue
                if kind == "reveal" and (not shot or e.data.get("verified") is not True):
                    continue
                t = shot.t if kind == "reveal" else anchor.t
                if e.t <= t < end:
                    key = e.a, _ASSISTS[kind]
                    links[key] = max(links.get(key, 0), min(500, t - e.t))
            owners = sorted({owner for owner, _ in links})
            length = _smoke_length(shot, smoke)
            spam = bool(
                length
                and shot.data.get("no_sight_500ms") is True
                and sum(s.pair == k.pair and shot.t - 400 <= s.t <= shot.t for s in r.by["shot"]) >= 3
            )
            rows.append(
                {
                    "round": r.number,
                    "time_ms": k.t,
                    "actor": k.a,
                    "target": k.b,
                    "tier": "fatal_hit" if fatal else "kill_time_proxy",
                    "assists": [
                        {"actor": a, "category": category, "overlap_ms": duration}
                        for (a, category), duration in sorted(links.items())
                    ],
                    "credits": [{"actor": a, "share": 1 / len(owners)} for a in owners],
                    "smoke_length_cm": length,
                    "smoke_spam_candidate": spam,
                }
            )
        turns.extend(_turns(r))
    return {
        "kills": rows,
        "assisted_kills": sum(bool(x["credits"]) for x in rows),
        "turns": turns,
        "anti_flash_dodges": sum(x["tier"] == "anti_flash_dodge" for x in turns),
    }
