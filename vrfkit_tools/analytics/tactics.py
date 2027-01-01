"""Opt-in tactical associations over one normalized match, with no I/O.

Input is a mapping with players (id, team), rounds (round_number, live_start_ms,
live_end_ms, attacker_team) and events (kind, time_ms, round, actor, target).
Round-local events and typed arrays such as shots, kills and movement also work.
Rounds retain physical order. A missing round number stays null. Unnumbered
events need a unique round window, including its opening and excluding its end.
Clocks are absolute replay milliseconds. Coordinates and distances are cm.
IDs are opaque local integers or strings. Only one-based roster aliases, numeric
measurements and closed categories leave this module. Never serialize input rows.

An event can also have header.key (time_ms, packet_id, sequence) and payload.
Supply explicit shot_key / fatal_damage_key links to id or complete key, and
actor_life / target_life when available. A Shot target means independently
directed fire. A LOS row asserts a calibrated visible interval [time_ms,end_ms)
with optional hidden_ms before onset. MovementTick can supply a validated cell,
lane, site, gate, distance_cm to site and optional interval end_ms. Missing
geometry never implies visibility. See each analyzer for additional contracts.

The v1 gameplay, report and vrfview adapters expose only available evidence.
A report describes observed events, never completeness, perception or intent.
Absent denominators are null. All thresholds are exploratory replay-clock
thresholds, not calibrated predictions. No private fields are copied through.
"""

from __future__ import annotations

import heapq
import math
from collections import Counter, defaultdict
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from itertools import combinations
from statistics import median

__all__ = [
    "analyze_contact_latency",
    "analyze_crossfires",
    "analyze_economy_impact",
    "analyze_map_control",
    "analyze_match_tactics",
    "analyze_spike_baits",
    "analyze_utility_assists",
    "classify_round_strategies",
]

_STREAMS = {
    "events": "",
    "spotting": "spotting",
    "snapshots": "snapshot",
    "sightings": "spotting",
    "los": "los",
    "shots": "shot",
    "damage": "damage",
    "kills": "kill",
    "deaths": "kill",
    "spike_actions": "spikeaction",
    "effects": "visioneffect",
    "statuses": "status",
    "casts": "abilitycast",
    "movement": "movementtick",
    "positions": "movementtick",
    "purchases": "purchase",
    "buy_requests": "buyrequest",
    "loot": "loot",
    "equipment": "equipment",
    "lives": "life",
}
_ALIASES = {
    "firstsight": "spotting",
    "minimapsnapshot": "snapshot",
    "spot": "spotting",
    "lineofsight": "los",
    "visibility": "los",
    "death": "kill",
    "fire": "shot",
    "position": "movementtick",
    "movement": "movementtick",
    "move": "movementtick",
    "ability": "abilitycast",
    "planting": "plantstart",
    "explode": "explosion",
    "cast": "abilitycast",
    "plantcomplete": "plant",
    "planted": "plant",
    "defusecomplete": "defuse",
    "defused": "defuse",
    "effect": "visioneffect",
}
_MAX_MS = 2**32 - 1


def _first(row, *keys, default=None):
    for key in keys:
        value = row.get(key)
        if value is not None:
            return value
    return default


def _token(value):
    return value.lower().replace("_", "").replace("-", "") if type(value) is str else ""


def _id(value):
    if value is None or type(value) is int:
        return value
    if isinstance(value, Mapping):
        if value.get("status", "resolved") != "resolved":
            return None
        value = _first(value, "player_state_ref", "id", "slot", "name")
    return value if type(value) in (int, str) and value != "" else None


def _key(value):
    if isinstance(value, Mapping):
        return (
            tuple(value[k] for k in ("time_ms", "packet_id", "sequence"))
            if all(type(value.get(k)) is int for k in ("time_ms", "packet_id", "sequence"))
            else None
        )
    return _id(value)


def _clock(value):
    return value if type(value) is int and 0 <= value <= _MAX_MS else None


def _number(value):
    return value if type(value) in (int, float) and abs(value) <= 2**53 - 1 else None


def _point(value):
    if isinstance(value, Mapping):
        value = (value.get("x"), value.get("y"), value.get("z", 0))
    if (
        isinstance(value, (list, tuple))
        and len(value) in (2, 3)
        and all(_number(x) is not None for x in value)
    ):
        return tuple(value) if len(value) == 3 else (*value, 0)
    return None


def _rows(value):
    if value is None:
        return
    if not isinstance(value, Iterable) or isinstance(value, (str, bytes, Mapping)):
        raise TypeError("expected a sequence of tactical rows")
    for row in value:
        if not isinstance(row, Mapping):
            raise TypeError("expected a tactical row")
        yield row


def _positive(value):
    if not _clock(value):
        raise ValueError("expected a positive millisecond interval")
    return value


def _rate(n, d):
    return n / d if d else None


@dataclass(slots=True, repr=False)
class _Event:
    t: int
    kind: str
    a: int | None
    b: int | None
    data: Mapping
    segment: int = 0
    life: int = 0
    other: int = 0

    @property
    def key(self):
        return _key(_first(self.data, "key", "id", "event_id"))

    @property
    def pair(self):
        return self.segment, self.a, self.life, self.b, self.other

    @property
    def until(self):
        end = _clock(_first(self.data, "end_ms", "end"))
        duration = _clock(self.data.get("duration_ms"))
        return end if end is not None else self.t + (duration or 0)

    @property
    def error(self):
        return _clock(self.data.get("uncertainty_ms")) or 0

    @property
    def xyz(self):
        return _point(_first(self.data, "xyz", "position", "location", "at", default=self.data))


@dataclass(slots=True, repr=False)
class _Round:
    number: int | None
    meta: Mapping
    teams: dict
    attack: object
    start: int
    end: int | None
    opened: int
    closed: int
    events: list = field(default_factory=list)
    by: dict = field(default_factory=lambda: defaultdict(list))
    stops: dict = field(default_factory=dict)
    cuts: dict = field(default_factory=dict)

    def allies(self, a, b):
        return a in self.teams and self.teams[a] == self.teams.get(b)

    def enemy(self, e):
        return e.a in self.teams and e.b in self.teams and not self.allies(e.a, e.b)

    def live(self, t):
        return self.start <= t and (self.end is None or t < self.end)

    def limit(self, e):
        return min(
            self.end if self.end is not None else _MAX_MS + 1,
            self.cuts.get(e.segment, _MAX_MS + 1),
            self.stops.get((e.a, e.life), _MAX_MS + 1),
            self.stops.get((e.b, e.other), _MAX_MS + 1),
        )

    def index(self):
        # Equal clocks use source order. A kill belongs to the victim's old life.
        epochs, labels, dead = Counter(), {}, set()
        segment, paused = 0, False
        self.events.sort(
            key=lambda e: (e.t, _clock(e.data.get("packet_id")) or 0, _id_int(e.data.get("sequence")))
        )
        for e in self.events:
            if e.kind == "movementtick" and "actor_life" not in e.data and e.b is None:
                if not paused and e.a not in dead and self.live(e.t):
                    e.segment, e.life = segment, epochs[e.a]
                    self.by["movementtick"].append(e)
                continue
            action = _token(_first(e.data, "action", "transition", "phase")) or e.kind
            if e.kind in ("matchflow", "gap", "reset", "pause", "resume"):
                if action == "reset" and e.t > self.start:
                    self.cuts[segment] = e.t
                    break
                self.cuts[segment] = e.t
                segment += 1
                if action in ("pause", "resume"):
                    paused = action == "pause"
                continue
            if paused:
                continue
            if e.kind in ("life", "connection", "revive", "spawn", "teleport", "cut"):
                if action in ("death", "leave", "disconnect"):
                    dead.add(e.a)
                elif action in ("revive", "spawn", "join", "reconnect", "reset"):
                    dead.discard(e.a)
                self.stops[e.a, epochs[e.a]] = e.t
                epochs[e.a] += 1
                labels.pop(e.a, None)
                self.by["boundary"].append(e)
                continue
            # Removal evidence can arrive after the recipient died. Retain it
            # for the preceding interval without admitting new combat actions.
            removal = e.kind in ("visioneffect", "status", "smoke", *_ASSISTS) and action in (
                "end",
                "remove",
                "expire",
            )
            ground_drop = e.kind == "loot" and _action(e) in ("drop", "ground")
            if (e.a in dead or e.b in dead) and not (removal or ground_drop):
                continue
            for pid, key in ((e.a, "actor_life"), (e.b, "target_life")):
                label = _id(e.data.get(key))
                if pid is not None and label is not None:
                    if labels.get(pid, label) != label:
                        self.stops[pid, epochs[pid]] = e.t
                        epochs[pid] += 1
                    labels[pid] = label
            e.segment, e.life, e.other = segment, epochs[e.a], epochs[e.b]
            if e.kind == "kill" and e.b is not None:
                self.stops[e.b, e.other] = e.t
                dead.add(e.b)
            if self.live(e.t) or removal or e.kind in ("purchase", "equipment", "loot", "buyrequest"):
                self.by[e.kind].append(e)
            if e.kind == "kill" and e.t >= self.start and self.enemy(e):
                self.by["all_kills"].append(e)
        self.events.clear()


def _id_int(value):
    return value if type(value) is int else 0


def _raw(doc):
    for stream, implied in _STREAMS.items():
        for row in _rows(doc.get(stream)):
            if "header" in row or "payload" in row:
                header = row.get("header") or {}
                payload = row.get("payload") or {}
                if not isinstance(header, Mapping) or not isinstance(payload, Mapping):
                    raise ValueError("invalid event envelope")
                key = header.get("key")
                if len(payload) == 1 and isinstance(next(iter(payload.values())), Mapping):
                    tag, body = next(iter(payload.items()))
                    if "kind" not in row:
                        row = {**row, "kind": tag}
                        payload = body
                if "kind" in row and "kind" in payload:
                    payload = {**payload, "effect_type": payload["kind"], "kind": row["kind"]}
                row = {**row, **payload, **header, **(key if isinstance(key, Mapping) else {})}
            kind = _token(implied or _first(row, "kind", "type", "event"))
            if implied in ("visioneffect", "status") and _token(row.get("kind")) in (*_ASSISTS, "smoke"):
                row = {**row, "effect_type": row["kind"]}
            if kind == "defusing" and type(row.get("active")) is bool:
                kind = "defusestart" if row["active"] else "defusestop"
            if kind == "spikeaction":
                kind = _token(row.get("action"))
            if row.get("round_status", "resolved") == "resolved":
                yield _ALIASES.get(kind, kind), row
    for row in _rows(doc.get("contacts")):
        yield "damage", {**row, "actor": row.get("damager")}
        if row.get("fatal") is True and _clock(row.get("death_ms")) is not None:
            yield "kill", {**row, "actor": row.get("killer"), "time_ms": row["death_ms"]}
    for track in _rows(doc.get("tracks")):
        samples = track.get("samples", [])
        if len(samples) % 6:
            raise ValueError("invalid movement samples")
        for t in (*track.get("cuts", []), *track.get("gaps", [])):
            yield "cut", {"p": track.get("p"), "t": t}
        for i in range(0, len(samples), 6):
            yield "track_sample", {"p": track.get("p"), "t": samples[i], "xyz": samples[i + 1 : i + 4]}


@dataclass(slots=True, repr=False)
class _Match:
    rounds: list
    geometry: Mapping | None


def _round_inputs(doc):
    # Physical ordinals own local rows. Only declarations can name a round
    # from outside it, even when a declared number equals another ordinal.
    metadata, declared, pending = {}, {}, []

    def add(meta, number):
        ordinal = _clock(_first(meta, "round_ordinal", default=len(metadata)))
        if ordinal is None or ordinal in metadata:
            raise ValueError("invalid or duplicate round")
        if number is not None:
            if _clock(number) is None or number in declared:
                raise ValueError("invalid or duplicate round")
            declared[number] = ordinal
        metadata[ordinal] = number, meta
        return ordinal

    for meta in _rows(doc.get("rounds")):
        ordinal = add(meta, _first(meta, "round_number", "round", "number"))
        pending.extend((ordinal, None, k, row) for k, row in _raw(meta))
        if _clock(meta.get("plant_ms")) is not None:
            plant = {"time_ms": meta["plant_ms"], "site": meta.get("plant_site")}
            pending.append((ordinal, None, "plant", plant))
    for k, row in _raw(doc):
        number = _first(row, "round_number", "round")
        if number is not None and _clock(number) is None:
            raise ValueError("invalid round")
        if k != "round":
            pending.append((None, number, k, row))
        elif number in declared:
            ordinal = declared[number]
            if _clock(_first(row, "round_ordinal", default=ordinal)) != ordinal:
                raise ValueError("invalid or duplicate round")
            metadata[ordinal] = number, {**metadata[ordinal][1], **row}
        else:
            add(row, number)
    if not metadata and pending:
        # Bare event streams can declare rounds through their own references.
        for number in sorted({n for _, n, _, _ in pending if n is not None}) or [None]:
            add({}, number)
    return metadata, declared, pending


def _match(data):
    if isinstance(data, _Match):
        return data
    doc = getattr(data, "document", data)
    if not isinstance(doc, Mapping):
        doc = {"events": doc}
    slots, teams = {}, {}

    def player(value, team=None):
        ref, side = _id(value), _id(team)
        if ref is None:
            return None
        slot = slots.setdefault(ref, len(slots) + 1)
        if side is not None:
            if slot in teams and teams[slot] != side:
                raise ValueError("conflicting team evidence")
            teams[slot] = side
        return slot

    for p in _rows(doc.get("players")):
        player(_first(p, "id", "slot", "actor_net_guid", "player_state_net_guid", "player_id"), p.get("team"))
    metadata, declared, pending = _round_inputs(doc)
    rounds, windows = {}, []
    for ordinal, (number, meta) in sorted(metadata.items()):
        start = _clock(_first(meta, "live_start_ms", "buy_end_ms", "live", "start_ms", "start", default=0))
        end = _clock(_first(meta, "live_end_ms", "post_round_ms", "post", "end_ms", "end"))
        if start is None or end is not None and end < start:
            raise ValueError("invalid round clock")
        attack = _id(
            _first(meta, "attacker_team", "attack", "attacking_team", default=doc.get("attacker_team"))
        )
        opened = _first(meta, "open_ms", "start", "start_ms")
        closed = _first(meta, "next_open_ms", "end", default=_MAX_MS + 1)
        if (
            opened is not None and _clock(opened) is None
            or type(closed) is not int
            or not (opened or 0) < closed <= _MAX_MS + 1
        ):
            raise ValueError("invalid round window")
        rounds[ordinal] = _Round(number, meta, teams, attack, start, end, opened or 0, closed)
        # Synthetic rows can give only a live clock. Keep pre-live purchases
        # for a single round or when their owner is explicit.
        lower = start if opened is None and len(metadata) > 1 else opened or 0
        windows.append((lower, closed, ordinal))
    for ordinal, number, k, row in pending:
        t = _clock(_first(row, "time_ms", "t", "start_ms", "timestamp_ms", "death_ms"))
        if t is None:
            continue
        if number is not None:
            ordinal = declared.get(number)
        elif ordinal is None:
            candidates = [i for lo, hi, i in windows if lo <= t < hi]
            if len(candidates) != 1:
                continue
            ordinal = candidates[0]
        current = rounds.get(ordinal)
        if current is None or not current.opened <= t < current.closed:
            continue
        if k == "track_sample":
            current.events.append(_Event(t, "movementtick", player(row["p"]), None, row))
            continue
        a = player(
            _first(
                row,
                "actor",
                "p",
                "player",
                "player_id",
                "observer_slot",
                "observer",
                "shooter",
                "killer",
                "damager",
                "caster",
                "payer",
            ),
            row.get("team"),
        )
        b = player(
            _first(row, "target", "victim", "seen_slot", "recipient", "target_id"), row.get("target_team")
        )
        if k in ("purchase", "buyrequest"):
            a = player(row.get("payer")) or a
            b = player(_first(row, "receiver", "beneficiary")) or b
        if k == "loot":
            # The previous holder can already be dead when custody reaches
            # the ground. They are not a target of a later pickup.
            transfer = _token(_first(row, "action", "transfer", "transition"))
            if transfer in ("drop", "ground"):
                a = player(row.get("from")) or a
            else:
                a = player(row.get("to")) or a
            b = None
        current.events.append(_Event(t, k, a, b, row))
    pending.clear()
    for r in rounds.values():
        r.index()
    return _Match(list(rounds.values()), doc.get("geometry"))


def _hits(r):
    return [
        e
        for e in r.by["damage"]
        if r.enemy(e) and (_number(_first(e.data, "dealt", "amount", "damage_taken", "damage")) or 0) > 0
    ]


def _enemy(r, kind):
    return [
        e
        for e in r.by[kind]
        if r.enemy(e) and e.data.get("ambiguous") is not True and e.data.get("target_linked") is not False
    ]


def _unique(events):
    """Ambiguous keys cannot be used for attribution."""
    result = {}
    for e in events:
        if e.key is not None:
            result[e.key] = None if e.key in result else e
    return result


def _link(index, e, name):
    linked = index.get(_key(e.data.get(name)))
    if linked and linked.pair == e.pair and linked.t <= e.t:
        return linked
    return None


def _sights(r):
    return [e for e in _enemy(r, "los") if e.data.get("visible", True) is True and e.until > e.t]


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


def _angle(u, v):
    length = math.hypot(*u) * math.hypot(*v)
    if length:
        dot = sum(a * b for a, b in zip(u, v))
        return math.degrees(math.acos(max(-1, min(1, dot / length))))
    return None


def _direction(p, q):
    return tuple(b - a for a, b in zip(p, q))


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


_ASSISTS = {
    "flash": "flash_assist",
    "blind": "flash_assist",
    "nearsight": "cc_assist",
    "concuss": "cc_assist",
    "stun": "cc_assist",
    "suppress": "cc_assist",
    "reveal": "recon_assist",
}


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


def _poses(r, times):
    """Sweep poses without carrying an observation across a gap or life end."""
    moves = iter(r.by["movementtick"])
    m = next(moves, None)
    active = {}
    for t in times:
        while m and m.t <= t:
            previous = active.get(m.a)
            if m.a and previous and previous.t == m.t and previous.data != m.data:
                active[m.a] = _Event(m.t, "conflict", m.a, None, {})
            elif m.a:
                active[m.a] = m
            m = next(moves, None)
        yield (
            t,
            {
                a: e
                for a, e in active.items()
                if e.kind != "conflict" and t < r.limit(e) and (e.t == t or t < e.until)
            },
        )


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


def _item(e):
    ref = _id(_first(e.data, "item_instance", "item_id"))
    return (ref, _id(e.data.get("generation"))) if ref is not None else None


def _action(e):
    return _token(_first(e.data, "action", "transfer", "transition"))


def _value(e):
    return _clock(_first(e.data, "price", "value", "replacement_price"))


def _buy(r):
    purchases, refunds, requests = {}, set(), set()
    for e in r.by["buyrequest"]:
        request = _id(e.data.get("request"))
        if e.t < r.start and _action(e) == "fulfill" and request is not None:
            requests.add((request, e.a, e.b))
    for e in r.by["purchase"]:
        item = _item(e)
        if e.t >= r.start or not item or not e.a:
            continue
        if e.data.get("refund") is True or _action(e) == "refund" or e.data.get("returned") is True:
            refunds.add(item)
        elif item in purchases and purchases[item] != e:
            purchases[item] = None
        else:
            purchases[item] = e
    inventory = sorted(r.by["equipment"] + r.by["loot"], key=lambda e: e.t)
    paid, gifts, fulfilled = Counter(), Counter(), set()
    for item, e in purchases.items():
        if not e or item in refunds:
            continue
        cost = _clock(e.data.get("net_paid"))
        if not cost:
            continue
        paid[e.a] += cost
        if e.a == e.b or not r.allies(e.a, e.b):
            continue
        history = [m for m in inventory if e.t <= m.t < r.start and _item(m) == item]
        delivered = e.data.get("delivered") is True
        if history:
            last = history[-1]
            delivered = last.a == e.b and _action(last) not in ("drop", "unequip", "ground")
        if delivered:
            gifts[e.a] += cost
            key = _id(e.data.get("request")), e.a, e.b
            if key in requests:
                fulfilled.add(key)
    return paid, gifts, fulfilled, len(refunds)


def _primary(e):
    return _token(e.data.get("slot")) == "primary" or e.data.get("rifle") is True


def _custody(r, following):
    inventory = sorted(
        [e for e in r.by["equipment"] + r.by["loot"] if _item(e) and _primary(e)], key=lambda e: e.t
    )
    ground, held, dropped, pending = {}, {}, {}, {}
    upgrades, saves = [], []

    def retained(pid, now):
        if pid in pending:
            pickup, increase = pending.pop(pid)
            now = min(now, r.cuts.get(pickup.segment, _MAX_MS), r.stops.get((pid, pickup.life), _MAX_MS))
            if now >= min(pickup.t + 1000, r.end if r.end is not None else _MAX_MS + 1):
                upgrades.append(
                    {"round": r.number, "actor": pid, "time_ms": pickup.t, "value_gain": increase}
                )

    for e in inventory:
        if not e.a:
            continue
        item = _item(e)
        old = held.get(e.a)
        if _action(e) in ("drop", "ground", "unequip"):
            if old and _item(old) == item:
                retained(e.a, e.t)
                dropped[e.a] = e.t, held.pop(e.a)
            if _action(e) != "unequip":
                ground[item] = e
            continue
        if old and _item(old) == item:
            continue
        if old and old.life != e.life:
            old = None
        retained(e.a, e.t)
        if not old and e.a in dropped and e.t - dropped[e.a][0] <= 1000:
            old = dropped.pop(e.a)[1]
        source = ground.pop(item, None)
        if (
            source
            and source.t <= e.t
            and source.a != e.a
            and source.segment == e.segment
            and r.live(e.t)
            and _action(e) == "pickup"
            and old
            and old.life == e.life
            and old.segment == e.segment
            and _item(old) != item
        ):
            before, after = _value(old), _value(e)
            if before is not None and after is not None and after > before:
                pending[e.a] = e, after - before
        held[e.a] = e
    if r.end is not None:
        for pid in list(pending):
            retained(pid, r.stops.get((pid, held[pid].life), r.end))
    winner = _id(r.meta.get("winning_team"))
    if (
        not following
        or r.end is None
        or winner not in r.teams.values()
        or r.cuts
        or following.meta.get("reset")
        or following.meta.get("side_switch")
        or r.attack is None
        or r.attack != following.attack
        or r.number is None
        or following.number != r.number + 1
    ):
        return upgrades, saves
    for pid, item in held.items():
        if r.teams.get(pid) in (None, winner) or item.t >= r.end or item.data.get("rifle") is not True:
            continue
        if (pid, item.life) in r.stops or _item(item)[1] is None:
            continue
        buy = [
            e
            for e in following.by["equipment"] + following.by["purchase"] + following.by["loot"]
            if e.a == pid and e.t < following.start and _primary(e)
        ]
        first = min(buy, key=lambda e: e.t, default=None)
        if (
            first
            and first.kind == "equipment"
            and _item(first) == _item(item)
            and _action(first) != "unequip"
            and first.data.get("carry_over") is True
        ):
            saves.append({"round": r.number, "actor": pid, "value": _value(item)})
    return upgrades, saves


def analyze_economy_impact(match_data) -> dict:
    """Count observed spending, proven deliveries, upgrades, carry and frag classes.

    Net paid credits use distinct Purchase.item_instance, beneficiary and
    delivered or equipment evidence before live start. Use generation and
    carry_over on the next buy for a rifle save. Both rounds must have
    consecutive declared numbers. A pre-kill objective lock
    requires no_alternative plus an all-defuser lower bound strictly greater
    than the remaining upper bound. Open kills carry no inferred win value.
    """
    rounds = _match(match_data).rounds
    frags, upgrades, saves = [], [], []
    paid, given, requests = Counter(), Counter(), Counter()
    excluded = 0
    for i, r in enumerate(rounds):
        spent, gifts, fulfilled, refunds = _buy(r)
        paid.update(spent)
        given.update(gifts)
        requests.update(payer for _, payer, _ in fulfilled)
        excluded += refunds
        improved, carried = _custody(r, rounds[i + 1] if i + 1 < len(rounds) else None)
        upgrades.extend(improved)
        saves.extend(carried)
        for k in r.by["all_kills"]:
            lo = _clock(k.data.get("min_defuse_ms"))
            hi = _clock(k.data.get("remaining_upper_ms"))
            decision = _clock(r.meta.get("decision_ms"))
            if decision is None:
                decision = r.end
            if decision is not None and k.t >= decision:
                kind = "post_round_exit"
            elif (
                lo is not None
                and hi is not None
                and lo > hi
                and k.data.get("no_alternative") is True
                and r.attack == r.teams[k.a]
                and any(p.t < k.t for p in r.by["plant"])
            ):
                kind = "objective_locked_exit"
            elif k.data.get("deciding") is True or k.data.get("interrupts_attempt") is True:
                kind = "impactful"
            else:
                kind = "open" if decision is not None else "unknown"
            frags.append({"round": r.number, "actor": k.a, "target": k.b, "time_ms": k.t, "category": kind})
    return {
        "kills": frags,
        "saved_rifles": saves,
        "upgrades": upgrades,
        "excluded_refunds": excluded,
        "payers": [
            {
                "actor": p,
                "paid": paid[p],
                "given": given[p],
                "fulfilled": requests[p],
                "generosity_pct": round(100 * given[p] / paid[p], 2),
            }
            for p in sorted(paid)
        ],
    }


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


def analyze_match_tactics(match_data) -> dict:
    """Normalize once and return a closed, JSON-safe report for the seven families."""
    match = _match(match_data)
    return {
        "schema_version": 1,
        "contact_latency": analyze_contact_latency(match),
        "crossfires": analyze_crossfires(match),
        "spike_baits": analyze_spike_baits(match),
        "utility_assists": analyze_utility_assists(match),
        "round_strategies": classify_round_strategies(match),
        "economy_impact": analyze_economy_impact(match),
        "map_control": analyze_map_control(match),
    }
