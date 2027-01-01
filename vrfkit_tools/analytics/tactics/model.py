"""Normalize tactical inputs and index evidence by round, segment and life."""

from __future__ import annotations

import math
from collections import Counter, defaultdict
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field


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
_ASSISTS = {
    "flash": "flash_assist",
    "blind": "flash_assist",
    "nearsight": "cc_assist",
    "concuss": "cc_assist",
    "stun": "cc_assist",
    "suppress": "cc_assist",
    "reveal": "recon_assist",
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


def _action(e):
    return _token(_first(e.data, "action", "transfer", "transition"))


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


def _angle(u, v):
    length = math.hypot(*u) * math.hypot(*v)
    if length:
        dot = sum(a * b for a, b in zip(u, v))
        return math.degrees(math.acos(max(-1, min(1, dot / length))))
    return None


def _direction(p, q):
    return tuple(b - a for a, b in zip(p, q))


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
