"""Associate observed sightings with directed shots, hits and kills."""

from __future__ import annotations

from collections import defaultdict
from statistics import median

from .model import (
    _MAX_MS,
    _clock,
    _enemy,
    _hits,
    _id,
    _link,
    _match,
    _positive,
    _sights,
    _token,
    _unique,
)


def _hit_source(hit, by_shot, eligible):
    if hit.data.get("firearm") is False:
        return None
    if hit.data.get("shot_key") is not None:
        return _link(by_shot, hit, "shot_key")
    weapon = _id(hit.data.get("weapon_epoch"))
    if weapon is None or hit.data.get("geometry_verified") is not True:
        return None
    candidates = [
        s
        for s in eligible
        if s.pair == hit.pair and _id(s.data.get("weapon_epoch")) == weapon and 0 <= hit.t - s.t <= 150
    ]
    return candidates[0] if len(candidates) == 1 else None


def _contacts(r):
    sights = _sights(r)
    used = set()
    for spot in sorted(r.by["snapshot"] + r.by["spotting"], key=lambda e: e.t):
        if _token(spot.data.get("scope")) == "team" or not spot.a:
            team = _id(spot.data.get("observer_team", spot.data.get("team")))
            if team is None:
                team = r.teams.get(spot.a)
            if team is not None and spot.b in r.teams and team != r.teams[spot.b]:
                yield spot, None, team
            continue
        if not r.enemy(spot):
            continue
        visual = _token(spot.data.get("edge")) in ("rise", "rising", "enter") and _token(
            spot.data.get("cause")
        ) in ("visual", "sight", "los")
        matches = (
            [
                s
                for s in sights
                if s.pair == spot.pair
                and abs(s.t - spot.t) + s.error + spot.error <= 100
                and (_clock(s.data.get("hidden_ms")) or 0) >= 500
            ]
            if visual
            else []
        )
        sight = matches[0] if len(matches) == 1 and id(matches[0]) not in used else None
        if sight:
            used.add(id(sight))
        yield spot, sight, None
    for sight in sights:
        if id(sight) not in used and (_clock(sight.data.get("hidden_ms")) or 0) >= 500:
            yield None, sight, None


def analyze_contact_latency(match_data, *, window_ms: int = 1500) -> dict:
    """Return separate snapshot and geometric proxies, never rendered reaction time.

    A personal visual rising edge can corroborate a LOS onset. Team snapshots
    expose no individual observer. A hit needs a shot key or a unique match
    within 150 ms on weapon_epoch and geometry_verified. Kills require
    fatal_damage_key. Bounds use supplied timing uncertainty only.
    """
    _positive(window_ms)
    episodes = []
    for r in _match(match_data).rounds:
        shots, hits, kills = _enemy(r, "shot"), _hits(r), _enemy(r, "kill")
        by_shot, by_hit = _unique(shots), _unique(hits)
        directed, shared = defaultdict(list), defaultdict(list)
        for shot in shots:
            directed[shot.pair].append(shot)
            shared[shot.segment, shot.b, shot.other, r.teams[shot.a]].append(shot)
        for spot, sight, team in _contacts(r):
            anchor = sight or spot
            stop = min(anchor.t + window_ms, r.limit(anchor), sight.until if sight else _MAX_MS + 1)
            if team is None:
                stop = min(
                    stop,
                    next(
                        (
                            e.t
                            for e in r.by["aimtransfer"]
                            if e.a == anchor.a and e.b != anchor.b and e.t >= anchor.t
                        ),
                        stop,
                    ),
                )
            if stop <= anchor.t:
                continue
            aimed = (
                shared[anchor.segment, anchor.b, anchor.other, team]
                if team is not None
                else directed[anchor.pair]
            )
            prefire = any(anchor.t - 250 <= s.t < anchor.t for s in aimed)
            eligible = [s for s in aimed if anchor.t <= s.t < stop] if not prefire else []
            first = eligible[0] if eligible else None
            linked = {id(s) for s in eligible}
            hit = producing = kill = None
            if first:
                for h in hits:
                    if h.t > stop:
                        break
                    source = _hit_source(h, by_shot, eligible)
                    if source and id(source) in linked:
                        hit, producing = h, source
                        break
                if hit:
                    for k in kills:
                        fatal = _link(by_hit, k, "fatal_damage_key")
                        if (
                            fatal
                            and fatal.pair == hit.pair
                            and hit.t <= fatal.t <= k.t <= stop
                            and id(_hit_source(fatal, by_shot, eligible)) in linked
                        ):
                            kill = k
                            break
            bounds = None
            if first and all(_clock(e.data.get("uncertainty_ms")) is not None for e in (first, anchor)):
                delay, error = first.t - anchor.t, first.error + anchor.error
                bounds = [delay - error, delay + error]
            episodes.append(
                {
                    "round": r.number,
                    "actor": anchor.a if team is None else None,
                    "target": anchor.b,
                    "tier": "team_snapshot"
                    if team is not None
                    else "corroborated_los"
                    if sight and spot
                    else "geometric_los"
                    if sight
                    else "snapshot",
                    "status": "prefire" if prefire else "response" if first else "censored",
                    "start_ms": anchor.t,
                    "end_ms": stop,
                    "shot_count": len(eligible),
                    "first_shot_ms": first.t if first else None,
                    "shot_delay_bounds_ms": bounds,
                    "first_damage_ms": hit.t if hit else None,
                    "kill_ms": kill.t if kill else None,
                    "hit_link": ("shot_key" if hit.data.get("shot_key") is not None else "geometry_proxy")
                    if hit
                    else None,
                    "snapshot_to_shot_ms": first.t - spot.t if spot and first and first.t >= spot.t else None,
                    "los_to_shot_ms": first.t - sight.t if sight and first else None,
                    "first_shot_to_hit_ms": hit.t - first.t if hit else None,
                    "hit_shot_to_hit_ms": hit.t - producing.t if hit else None,
                    "first_shot_hit": producing is first if hit else None,
                    "hit_to_kill_ms": kill.t - hit.t if kill else None,
                    "onset_to_kill_ms": kill.t - anchor.t if kill else None,
                }
            )
    delays = {}
    for name, key in (
        ("snapshot", "snapshot_to_shot_ms"),
        ("team_snapshot", "snapshot_to_shot_ms"),
        ("geometric_los", "los_to_shot_ms"),
    ):
        values = [
            e[key]
            for e in episodes
            if e[key] is not None and (e["tier"] == "team_snapshot") == (name == "team_snapshot")
        ]
        delays[name] = {"observed": len(values), "median_ms": median(values) if values else None}
    return {
        "clock": "replay_ms",
        "episodes": episodes,
        "delays": delays,
        "responses": sum(e["status"] == "response" for e in episodes),
    }
