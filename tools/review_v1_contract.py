"""Check an optional vrfview v1 review. Only fixed diagnostics and counts leave the CLI.

validate() enforces the producer contract. read_review() implements the more
permissive import policy, copying only checked families. check_producer() also
requires independent controls for core stability and main-stream evidence.
"""
from __future__ import annotations

import argparse
from bisect import bisect_right
from collections import Counter, defaultdict
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass, replace
import gzip
import io
import json
import math
from pathlib import Path
import re
import shutil
import sys
from tempfile import TemporaryDirectory
import zlib

if __package__:
    from .atomic_io import strict_json_loads
else:
    from atomic_io import strict_json_loads


MAX_SAFE = 2**53 - 1
MAX_RECORDS = 65_536
MAX_SAMPLES = 262_144
MAX_VERTICES = 8_192
MAX_BYTES = 256 << 20  # Independent input bound, including decompressed JSON.

FAMILIES = (
    "wallPaths", "gunRequests", "weaponDrops", "weaponPickups", "transfers",
    "ultSteps", "ultUses", "orbPickups", "skillLineage", "activeEffects",
    "transitions", "votes", "timeouts", "timerPauses", "matchEnd", "spikeClocks",
)
RESERVED = ("deathSpots", "lastSeen", "forecasts", "projectileRuns")
GUNS = (
    "Classic", "Shorty", "Frenzy", "Ghost", "Compact Pistol", "Bandit", "Sheriff", "Stinger",
    "Spectre", "Bucky", "Judge", "Bulldog", "Warden", "Guardian", "Phantom", "Vandal",
    "Marshal", "Operator", "Outlaw", "Ares", "Odin",
)
TEAMS = ("Red", "Blue")
EFFECTS = ("ability", "smoke", "ground", "trap", "wall", "patch", "cells", "blind", "ultimate")
EVENTS = EFFECTS + (
    "kill", "revive", "damage", "shot", "carry", "drop", "planting", "plant",
    "fuse", "progress", "defusing", "defuse", "explode", "switch",
)
LAYER_STATES = ("present", "partial", "empty", "unavailable")
_DIAGNOSTICS = frozenset(f"review_{family}_{suffix}" for family in FAMILIES
                         for suffix in ("Rejected", "Unsupported", "Conflict", "Ambiguous", "NoLink"))
# JavaScript has one number type. Permit integral numbers only during a
# viewer import, without walking or copying untrusted families ahead of caps.
_VIEWER_NUMBERS = ContextVar("review_v1_viewer_numbers", default=False)


class Invalid(ValueError):
    """Reasons and family names are constants, never strings from a replay."""

    def __init__(self, reason="invalid", family=None):
        self.reason, self.family = reason, family
        super().__init__(reason if family is None else f"{family} {reason}")


def _check(predicate, reason="invalid"):
    if not predicate:
        raise Invalid(reason)


def _integer(n, maximum=MAX_SAFE):
    if type(n) is float and _VIEWER_NUMBERS.get() and n.is_integer():
        n = int(n)
    _check(type(n) is int and 0 <= n <= maximum)
    return n


def _number(n):
    _check(type(n) in (int, float) and -MAX_SAFE <= n <= MAX_SAFE)
    return n


def _finite(n):
    # Only spatial coordinates and integer links have a safe-integer bound.
    _check(type(n) in (int, float) and math.isfinite(n))
    return n


def _token(v, choices):
    _check(type(v) is str and v in choices)
    return v


def _label(v):
    # JavaScript counts UTF-16 code units.
    _check(type(v) is str and 0 < len(v) <= 256 and len(v.encode("utf-16-le", "surrogatepass")) <= 512)


def _array(a):
    _check(type(a) is list)
    return a


def _mapping(v, required=""):
    _check(type(v) is dict and all(key in v for key in required.split()))
    return v


def _strict(v, required, optional=""):
    _mapping(v, required)
    _check(v.keys() <= set((required + " " + optional).split()) and None not in v.values())


def _point(v, size=3):
    _check(len(_array(v)) == size)
    return [_number(n) for n in v]


def _ordered(rows):
    previous = -1
    for row in _array(rows):
        _mapping(row, "t")
        _check(_integer(row["t"]) >= previous)
        previous = row["t"]
        yield row


def _person(value, players):
    _check(_integer(value) in players)
    return value


def _samples(data, stride, start=0, end=MAX_SAFE):
    _check(_array(data) and not len(data) % stride)
    prior = -1
    for i in range(0, len(data), stride):
        t = _integer(data[i])
        _check(prior < t and start <= t <= end)
        prior = t
        for j in range(i + 1, i + stride):
            _number(data[j])


def _metadata(value, depth=0):
    _check(depth <= 64)
    if type(value) is dict:
        for key, item in value.items():
            _check(type(key) is str)
            _metadata(item, depth + 1)
    elif type(value) is list:
        for item in value:
            _metadata(item, depth + 1)
    elif value is not None and type(value) not in (str, bool):
        _finite(value)


def _round_details(row, players, last):
    if "loadouts" in row:
        _check("live" in row)
        seen = set()
        for item in _array(row["loadouts"]):
            _mapping(item, "p primary sidearm armorType")
            _check(_person(item["p"], players) not in seen)
            seen.add(item["p"])
            for key in ("primary", "sidearm"):
                if item[key] is not None:
                    _label(item[key])
            _check(item["armorType"] in (None, "Heavy", "Light", "Plasma"))
    tactics = _mapping(row.get("tactics", {}))
    for key in ("firstHit", "firstKill"):
        if key in tactics:
            event = _mapping(tactics[key], "t p target")
            _check(row["start"] <= _integer(event["t"]) < row["end"] + last)
            _check(_person(event["p"], players) != _person(event["target"], players))
    for window in _array(tactics.get("clutches", [])):
        _mapping(window, "t p against")
        _person(window["p"], players)
        _check(0 < _integer(window["against"]) < len(players))
        _check(row["start"] <= _integer(window["t"]) < row["end"])
        if "end" in window:
            _check(window["t"] < _integer(window["end"]) <= row["end"])
        _check(type(window.get("won", False)) is bool)


def _event(e, players):
    kind = _token(e.get("kind"), EVENTS)
    for key in ("target", "caster", "credit"):
        if key in e:
            _person(e[key], players)
    _check(("caster" not in e or kind == "revive") and ("credit" not in e or kind == "damage"))
    if "end" in e:
        _check(_integer(e["end"]) >= e["t"])
    for key in ("at", "vector"):
        if key in e:
            _point(e[key])
    if "motion" in e:
        stop = MAX_SAFE
        if e.get("projectile") or e.get("targeting") == "cursor":
            stop = _integer(e.get("end")) - (e.get("targeting") == "cursor")
        _samples(e["motion"], 4, e["t"], stop)
    for key in ("active", "lethal", "head", "wallbang", "estimate", "zoomed", "postPlant"):
        _check(type(e.get(key, False)) is bool)
    for key in ("radius", "referenceRadius"):
        if key in e:
            _check(_number(e[key]) > 0)
    for point in _array(e.get("points", [])):
        _point(point, 2)
    if "times" in e:
        _check("points" in e and len(_array(e["times"])) == len(e["points"]))
        for time in e["times"]:
            _integer(time)
    if "segments" in e:
        _check(kind == "wall")
        for segment in _array(e["segments"]):
            _mapping(segment, "t points")
            _check(e["t"] <= _integer(segment["t"]) <= _integer(segment.get("end", MAX_SAFE)))
            _check(len(_array(segment["points"])) == 2)
            for point in segment["points"]:
                _point(point, 2)
    if "wallPath" in e:
        _check(kind == "wall" and e.get("estimate") and "points" in e)
        _check(e["wallPath"] == "centerline" or e["wallPath"] == "planned" and len(e["points"]) == 2)
    if "emptyPatch" in e:
        _check(kind == "ground" and e["emptyPatch"] is True and
               not e.keys() & {"radius", "referenceRadius", "points"})
    if "fadeAt" in e:
        _check(e["t"] <= _integer(e["fadeAt"]) <= e.get("end", MAX_SAFE))
    if "assists" in e:
        _check(kind == "kill")
        for assist in _array(e["assists"]):
            _person(_mapping(assist).get("p"), players)
            if "kind" in assist:
                _token(assist["kind"], ("Smoke", "Blind", "Reveal", "Heal", "Suppression", "CombatBuff",
                                        "Slow", "Concussion", "Resurrection", "Detain", "Decay", "Vulnerable"))
    if "hitRegion" in e or "zoomed" in e:
        _check(kind in ("kill", "damage"))
        if "hitRegion" in e:
            _token(e["hitRegion"], ("normal", "head", "legs"))
            _check("head" not in e or e["head"] == (e["hitRegion"] == "head"))
    if "tradeMs" in e:
        _check(kind == "kill" and _integer(e["tradeMs"], 5000) > 0)
    _check("postPlant" not in e or kind == "kill")
    if "extraVectors" in e:
        _check(kind == "shot" and "vector" in e and len(_array(e["extraVectors"])) <= 14)
        for v in e["extraVectors"]:
            _point(v)
    if "projectileCount" in e:
        _check(kind == "shot")
        _integer(e["projectileCount"])
    for key in ("specKey", "effectAgent", "site"):
        if key in e:
            _label(e[key])
    _check("specKey" not in e or re.fullmatch(r"[A-Za-z0-9_.-]{1,48}", e["specKey"]))
    _check("effectAgent" not in e or re.fullmatch(r"[A-Za-z]{2,24}", e["effectAgent"]))
    if "section" in e:
        section = e["section"]
        _check(section is None or _integer(section, 2) >= 0)
        _check(kind == "progress" or kind == "defusing" and section == 1)
    if "viaProxy" in e:
        _check(e["viaProxy"] == "Wingman" and kind in ("carry", "planting", "plant", "defusing", "defuse"))
    if "outcome" in e:
        _token(e["outcome"], ("planted", "cancelled", "superseded", "open_at_end", "completed", "bomb_closed"))
    if "summon" in e or "projectile" in e or "targeting" in e:
        _check(kind == "ability" and "at" in e)
        if "summon" in e:
            _check(e["summon"] is True and e.get("slot") in (3, 4, 5, 9) and "end" in e)
        if "projectile" in e:
            _check(e["projectile"] is True and "summon" not in e and "targeting" not in e and
                   "motion" in e and e.get("end", 0) > e["t"] and e.get("slot", 3) in (3, 4, 5, 9))
        if "targeting" in e:
            _token(e["targeting"], ("single", "multi", "cursor"))
            _check("summon" not in e and "p" in e and e.get("slot") in (5, 9))
            _check(e["targeting"] == "multi" or "points" not in e)
            _check(e["targeting"] == "cursor" or "motion" not in e)
            _check(e["targeting"] != "cursor" or e.get("end", 0) > e["t"])
    if "openedAt" in e:
        _check(e.get("summon") and _integer(e["openedAt"]) <= e["t"])


def _core(bundle):
    _mapping(bundle, "format version map players rounds tracks events states provenance")
    _check(bundle["format"] == "vrfview" and _integer(bundle["version"]) == 1)
    level = _mapping(bundle["map"], "name")
    _label(level["name"])
    if "url" in level:
        _label(level["url"])
    players = {}
    for p in _array(bundle["players"]):
        _mapping(p, "id label agent team")
        _check(_integer(p["id"]) > 0 and p["id"] not in players)
        _check(p["team"] is None or p["team"] in TEAMS)
        _label(p["label"])
        if p["agent"] is not None:
            _label(p["agent"])
        if "role" in p:
            _label(p["role"])
        players[p["id"]] = p["team"]
    rounds = _array(bundle["rounds"])
    _check(players and rounds and _array(bundle["tracks"]))
    stop = 0
    for n, r in enumerate(rounds, 1):
        _mapping(r, "number start end")
        _check(_integer(r["number"]) == n and stop <= _integer(r["start"]) < _integer(r["end"]))
        stop = r["end"]
        _check(r["start"] <= _integer(r.get("live", r["start"])) <= _integer(r.get("post", stop)) <= stop)
        for key in ("winner", "attack"):
            if key in r:
                _token(r[key], TEAMS)
        if "result" in r:
            _label(r["result"])
        if "sourceNumber" in r:
            _integer(r["sourceNumber"])
        if "sourceBase" in r:
            _check(n == 1)
            _integer(r["sourceBase"], 1)
        _check(type(r.get("scoreAward", False)) is bool and type(r.get("hasPlayedResult", False)) is bool
               and not (r.get("scoreAward") and r.get("hasPlayedResult")))
        _round_details(r, players, n == len(rounds))
    seen = set()
    for track in bundle["tracks"]:
        _mapping(track, "p samples")
        _check(_person(track["p"], players) not in seen)
        seen.add(track["p"])
        a = track["samples"]
        _samples(a, 6)
        i = 6
        for t in _array(track.get("cuts", [])):
            _integer(t)
            while i < len(a) and a[i] < t:
                i += 6
            _check(i < len(a) and a[i] == t)
            i += 6
        previous = a[0]
        for t in _array(track.get("gaps", [])):
            _check(_integer(t) > previous)
            previous = t
    for key in ("events", "states"):
        for e in _ordered(bundle[key]):
            if key == "states" or "p" in e:
                _person(e.get("p"), players)
            if "weapon" in e and (key == "events" or e["weapon"] is not None):
                _label(e["weapon"])
            if "armorType" in e:
                _check(e["armorType"] in (None, "Heavy", "Light", "Plasma"))
            if key == "events":
                _event(e, players)
            else:
                _check(e.get("temporary") in (None, "instant", "down"))
                _check(type(e.get("ultReady", False)) is bool)
                _check(e.get("equippedSlot", 3) in (3, 4, 5, 9))
                _check(e.get("reloading") is None or type(e["reloading"]) is bool)
                for k in ("magazineAmmo", "reserveAmmo"):
                    if e.get(k) is not None:
                        _integer(e[k])
            for k in ("hp", "overheal", "armor", "regenPool", "credits", "ult", "amount", "taken",
                      "ammo", "seconds", "burst", "slot", "assists" if key == "states" else "t"):
                if k in e and not (e[k] is None and (k in ("armor", "regenPool") or
                                                     k == "seconds" and e.get("kind") in ("fuse", "progress"))):
                    _finite(e[k])
    p = _mapping(bundle["provenance"], "source build vrfkitVersion redacted notes manifest layers counts diagnostics")
    _metadata(p)
    _label(p["source"])
    for key in ("build", "vrfkitVersion"):
        if p[key] is not None:
            _label(p[key])
    _check(type(p["redacted"]) is bool and all(type(s) is str for s in _array(p["notes"])))
    _mapping(p["manifest"])
    _mapping(p.get("extractors", {}))
    _check(p.get("roster", "players") in ("players", "actors"))
    _check(_finite(p.get("sampleHz", 0)) >= 0)
    for layer in _mapping(p["layers"]).values():
        _token(layer, LAYER_STATES)
    for key in ("counts", "diagnostics", "tables"):
        if key == "tables" and p.get(key) is None:
            continue
        for value in _mapping(p.get(key, {})).values():
            _finite(value)
    return players


@dataclass
class _Budget:
    records: int = 0
    samples: int = 0

    def take(self, rows, *, vertices=False):
        size = len(_array(rows))
        if vertices:
            _check(size <= MAX_VERTICES, "limit")
            self.samples += size
        else:
            self.records += size
        _check(self.records <= MAX_RECORDS and self.samples <= MAX_SAMPLES, "limit")
        return rows

    def point(self, at):
        self.samples += 1
        _check(self.samples <= MAX_SAMPLES, "limit")
        return _point(at)


@dataclass(frozen=True)
class Result:
    review: dict | None
    warnings: tuple[tuple[str | None, str], ...]
    records: int = 0
    samples: int = 0


class _Reader:
    """Consume one family at a time in dependency order. Never compact a bad list."""

    def __init__(self, bundle, players):
        self.players = players
        self.rounds = bundle["rounds"]
        self.starts = [r["start"] for r in self.rounds]
        self.events = bundle["events"]
        self.states = bundle["states"]
        self.review = {"revision": 1}
        self.budget = _Budget()
        self.lost_link = False

    def segment(self, t, *, required=True):
        i = bisect_right(self.starts, _integer(t)) - 1
        if i >= 0 and (t < self.rounds[i]["end"] or i + 1 == len(self.rounds) and t == self.rounds[i]["end"]):
            return i
        _check(not required)
        return None

    def link(self, row, key, target, used=None):
        if key not in row:
            return None
        i = _integer(row[key])
        if target is None:
            self.lost_link = True
            del row[key]
            return None
        _check(i < len(target))
        if used is not None:
            _check(i not in used)
            used.add(i)
        row[key] = i
        return target[i]

    def rows(self, data, required, optional="", *, local=True):
        for source in _ordered(self.budget.take(data)):
            _strict(source, required, optional)
            if local:
                self.segment(source["t"])
            if "p" in source:
                _person(source["p"], self.players)
            if "gun" in source:
                _token(source["gun"], GUNS)
            row = source.copy()
            row["t"] = _integer(source["t"])
            if "at" in row:
                row["at"] = self.budget.point(row["at"])
            yield row

    def interval(self, row, prior):
        t = row["t"]
        _check(prior <= t)
        if "end" not in row:
            return math.inf
        end = _integer(row["end"])
        _check(t < end <= self.rounds[self.segment(t)]["end"])
        return end

    def walls(self, data):
        seen = set()
        output = []
        previous = -1
        for source in self.budget.take(data):
            _strict(source, "route pieces", "p active baseEvents")
            _token(source["route"], ("tunnel", "anchor", "flame", "screen"))
            if "p" in source:
                _person(source["p"], self.players)
            pieces = []
            last = -1
            for vertices in self.budget.take(source["pieces"]):
                piece = []
                for v in self.budget.take(vertices, vertices=True):
                    _check(len(_array(v)) == 4 and _integer(v[0]) >= last)
                    piece.append(_point(v, 4))
                    last = v[0]
                _check(piece)
                pieces.append(piece)
            _check(pieces and pieces[0][0][0] >= previous)
            previous = pieces[0][0][0]
            segment = self.segment(previous)
            _check(self.segment(last) == segment)
            row = dict(source, pieces=pieces)
            if "active" in row:
                prior = previous
                active = []
                for window in self.rows(row["active"], "t", "end"):
                    _check(self.segment(window["t"]) == segment)
                    prior = self.interval(window, prior)
                    active.append(window)
                row["active"] = active
            if "baseEvents" in row:
                indices = []
                for ref in self.budget.take(row["baseEvents"]):
                    i = _integer(ref)
                    _check(i < len(self.events) and i not in seen)
                    seen.add(i)
                    event = self.events[i]
                    _check(event["kind"] == "wall" and self.segment(event["t"]) == segment)
                    _check("p" not in row or "p" not in event or event["p"] == row["p"])
                    indices.append(i)
                row["baseEvents"] = indices
            output.append(row)
        return output

    def requests(self, data):
        opened, used, output = {}, set(), []
        for row in self.rows(data, "t p op", "gun make cancel by purchase registry"):
            op, p, t = row["op"], row["p"], row["t"]
            if op == "make":
                _strict(row, "t p op", "gun")
                opened[p] = len(output)
            else:
                make = self.link(row, "make", output)
                if make:
                    _check(make["op"] == "make" and make["p"] == p and
                           self.segment(make["t"]) == self.segment(t))
                if op == "cancel":
                    _strict(row, "t p op", "make")
                    _check(not make or opened.get(p) == row["make"])
                else:
                    _check(op == "fulfill")
                    purchase = _token(row.get("purchase"), ("exact", "none", "ambiguous", "reused", "unresolved"))
                    if "by" in row:
                        _person(row["by"], self.players)
                    cancel = self.link(row, "cancel", output, used)
                    _check(bool(make) == bool(cancel))
                    if make:
                        _check(cancel["op"] == "cancel" and cancel.get("make") == row["make"] and
                               cancel["p"] == p and cancel["t"] == t and p not in opened)
                        _check("gun" in row and make.get("gun") == row["gun"])
                    if "registry" in row:
                        _check(purchase == "exact")
                        _token(row["registry"], ("verified", "partial", "unregistered"))
                    if purchase == "exact":
                        _check(make and "by" in row and row["by"] != p and self.players[p] and
                               self.players[p] == self.players[row["by"]])
                opened.pop(p, None)
            output.append(row)
        return output

    def pickups(self, data):
        output, used = [], set()
        for row in self.rows(data, "t p gun", "at drop"):
            drop = self.link(row, "drop", self.review.get("weaponDrops"), used)
            if drop:
                _check(drop["gun"] == row["gun"] and drop["t"] <= row["t"] and
                       self.segment(drop["t"]) == self.segment(row["t"]))
            output.append(row)
        return output

    def transfers(self, data):
        output, pickups, requests = [], set(), set()
        drops = self.review.get("weaponDrops")
        targets = self.review.get("weaponPickups") if drops is not None else None
        for row in self.rows(data, "t from to gun", "pickup request"):
            sender, recipient = (_person(row[key], self.players) for key in ("from", "to"))
            _check(sender != recipient)
            pickup = self.link(row, "pickup", targets, pickups)
            if pickup:
                _check(pickup["t"] == row["t"] and pickup["p"] == recipient and pickup["gun"] == row["gun"]
                       and "drop" in pickup and drops[pickup["drop"]]["p"] == sender)
            request = self.link(row, "request", self.review.get("gunRequests"), requests)
            if request:
                _check(request["op"] == "fulfill" and request["purchase"] == "exact" and
                       request["p"] == recipient and request["by"] == sender and request["gun"] == row["gun"]
                       and request["t"] <= row["t"] and self.segment(request["t"]) == self.segment(row["t"]))
            output.append(row)
        return output

    def steps(self, data):
        previous, output = {}, []
        states = iter(self.states)
        state = next(states, None)
        tick = -1
        for row in self.rows(data, "t p", "held acquired interrupted"):
            t, p = row["t"], row["p"]
            if t != tick:
                tick, writes, seen = t, {}, set()
                while state is not None and state["t"] <= t:
                    if state["t"] == t and "ult" in state:
                        player, value = state["p"], state["ult"]
                        writes[player] = value if writes.get(player, value) == value else None
                    state = next(states, None)
            _check(p not in seen)
            seen.add(p)
            if "interrupted" in row:
                _check(row["interrupted"] is True and len(row) == 3)
                previous.pop(p, None)
            else:
                _check("held" in row or "acquired" in row)
                if "held" in row:
                    _check(_integer(row["held"], 9) == writes.get(p))
                if "acquired" in row:
                    _check(_integer(row["acquired"]) > 0)
                h, a = previous.get(p, (None, None))
                held, acquired = row.get("held", h), row.get("acquired", a)
                if acquired is not None:
                    _check(held is None or held <= acquired)
                    if a is not None:
                        _check(acquired >= a and (h is None or held - h <= acquired - a))
                previous[p] = held, acquired
            output.append(row)
        return output

    def uses(self, data):
        output = []
        for row in self.rows(data, "t", "p repeatOf"):
            first = self.link(row, "repeatOf", output)
            if first:
                _check(first["t"] == row["t"] and first.get("p") == row.get("p") and "repeatOf" not in first)
            output.append(row)
        return output

    def effects(self, data, *, lineage):
        output, ends, seen = [], {}, set()
        signals = {"screen": "wall", "cloud": "smoke", "burrowed": "trap"}
        fields = "owner instigator hops" if lineage else "p end signal"
        for row in self.rows(data, "t event", fields):
            t, i = row["t"], row["event"]
            event = self.link(row, "event", self.events, seen if lineage else None)
            _check(event["kind"] in EFFECTS and event["t"] <= t < event.get("end", math.inf) and
                   self.segment(event["t"]) == self.segment(t))
            if lineage:
                _check("owner" in row or "instigator" in row)
                for key in ("owner", "instigator"):
                    if key in row:
                        _person(row[key], self.players)
                _check(("hops" in row) == ("instigator" in row))
                if "hops" in row:
                    _check(_integer(row["hops"], 2) > 0)
            else:
                ends[i] = self.interval(row, ends.get(i, -1))
                if "signal" in row:
                    signal = _token(row["signal"], signals)
                    _check(event["kind"] == signals[signal] and row.get("end", t) <= event.get("end", math.inf))
            output.append(row)
        return output

    def transitions(self, data):
        seen, output = {}, []
        for row in self.rows(data, "t r phase", local=False):
            t, r = row["t"], _integer(row["r"], len(self.rounds))
            _check(r > 0)
            row["r"] = r
            phase = _token(row["phase"], ("reset", "buy", "live", "post", "switch", "result"))
            segment = self.rounds[r - 1]
            if (r, phase) in seen:
                # Overtime can place one switch on either side of play.
                _check(phase == "switch" and r > 1 and "live" in segment and "post" in segment and
                       seen[r, phase] <= segment["live"] < segment["post"] <= t)
            seen[r, phase] = t
            if phase == "result":
                _check(t >= segment["start"] and
                       (segment.get("winner") or segment.get("result") or segment.get("hasPlayedResult")))
            else:
                _check(self.segment(t) == r - 1)
            if phase in ("live", "post"):
                _check(t == segment.get(phase))
            if phase == "buy":
                _check(t <= segment.get("live", segment["end"]))
            output.append(row)
        return output

    def votes(self, data):
        output = []
        for row in self.rows(data, "t kind states", "stage team yes no needed thresholdMet", local=False):
            _token(row["kind"], ("timeout", "draw", "surrender"))
            if "stage" in row:
                _check(row["kind"] == "draw" and _integer(row["stage"], 3) > 0)
            if "team" in row:
                _token(row["team"], TEAMS)
            states = []
            for state in self.rows(row["states"], "t code", local=False):
                _check(_integer(state["code"], 4) > (states[-1]["code"] if states else 0))
                states.append(state)
            _check(states and states[0]["t"] == row["t"])
            row["states"] = states
            for k in ("yes", "no", "needed"):
                if k in row:
                    _integer(row[k], 10)
            _check(row.get("yes", 0) + row.get("no", 0) <= 10)
            if "thresholdMet" in row:
                _check("yes" in row and row.get("needed") and
                       row["thresholdMet"] is (row["yes"] >= row["needed"]))
            output.append(row)
        return output

    def timeouts(self, data):
        output, used = [], set()
        for row in self.rows(data, "t end", "vote", local=False):
            t = row["t"]
            _check(t < _integer(row["end"]) and (not output or t >= output[-1]["end"]))
            vote = self.link(row, "vote", self.review.get("votes"), used)
            if vote:
                _check(vote["kind"] == "timeout" and vote.get("thresholdMet") is True and
                       any(s["code"] == 3 and s["t"] == t for s in vote["states"]))
            output.append(row)
        return output

    def completion(self, data):
        self.budget.take([data])
        _strict(data, "t basis played awards", "winner vote")
        row = data.copy()
        _strict(row["played"], "Red Blue")
        t = _integer(row["t"])
        basis = _token(row["basis"], ("playedLeader", "surrenderAwards", "tiedWithoutWinner"))
        winner = row.get("winner")
        if winner is not None:
            _token(winner, TEAMS)
        played = row["played"] = {k: _integer(row["played"][k]) for k in TEAMS}
        observed = Counter()
        unknown = awards_in_core = 0
        for r in self.rounds:
            if r.get("scoreAward"):
                _check(r.get("winner", winner) == winner)
                awards_in_core += 1
            elif r.get("result") != "surrendered" and r.get("hasPlayedResult") is not False:
                if "winner" in r:
                    _check(r["start"] <= t)
                    observed[r["winner"]] += 1
                else:
                    unknown += 1
        _check(all(played[k] >= observed[k] for k in TEAMS) and
               sum(played.values()) - sum(observed.values()) <= unknown)
        awards = []
        for award in self.rows(row["awards"], "t index team", local=False):
            _check(award["t"] == t and award["team"] == winner and
                   _integer(award["index"]) == sum(played.values()) + len(awards))
            awards.append(award)
        row["awards"] = awards
        _check(len(awards) >= awards_in_core and bool(awards) == (basis == "surrenderAwards"))
        if basis == "tiedWithoutWinner":
            _check(winner is None and played["Red"] == played["Blue"])
        else:
            other = "Blue" if winner == "Red" else "Red"
            _check(winner and played[winner] + len(awards) > played[other])
        vote = self.link(row, "vote", self.review.get("votes"))
        if vote:
            expected = "surrender" if basis == "surrenderAwards" else "draw"
            _check(basis != "playedLeader" and vote["kind"] == expected and vote.get("thresholdMet") is True
                   and any(s["code"] == 3 and s["t"] <= t for s in vote["states"]))
        return row

    def clocks(self, data):
        output, used = [], set()
        plants, terminals = Counter(), defaultdict(list)
        for event in self.events:
            if event["kind"] not in ("plant", "defuse", "explode"):
                continue
            i = self.segment(event["t"], required=False)
            if i is not None:
                if event["kind"] == "plant":
                    plants[i] += 1
                else:
                    terminals[i].append((event["t"], event["kind"]))
        for row in self.rows(data, "t event samples unreadable increases", "terminal terminalAt"):
            t = row["t"]
            i = self.segment(t)
            event = self.link(row, "event", self.events, used)
            _check(event["kind"] == "plant" and event["t"] == t and not event.get("estimate") and plants[i] == 1)
            samples = _integer(row["samples"])
            unreadable = _integer(row["unreadable"], samples)
            _integer(row["increases"], max(0, samples - unreadable - 1))
            _check(("terminal" in row) == ("terminalAt" in row))
            if "terminal" in row:
                at = _integer(row["terminalAt"])
                _check(at >= t and self.segment(at) == i)
                outcome = _token(row["terminal"], ("defused", "exploded"))
                kind = "defuse" if outcome == "defused" else "explode"
                _check(not terminals[i] or terminals[i] == [(at, kind)])
            output.append(row)
        return output

    def pauses(self, data):
        output = list(self.rows(data, "t paused", local=False))
        _check(all(type(row["paused"]) is bool for row in output))
        return output

    def parse(self, family, data):
        return {
            "wallPaths": self.walls,
            "gunRequests": self.requests,
            "weaponDrops": lambda v: list(self.rows(v, "t p gun", "at")),
            "weaponPickups": self.pickups,
            "transfers": self.transfers,
            "ultSteps": self.steps,
            "ultUses": self.uses,
            "orbPickups": lambda v: list(self.rows(v, "t p", "at")),
            "skillLineage": lambda v: self.effects(v, lineage=True),
            "activeEffects": lambda v: self.effects(v, lineage=False),
            "transitions": self.transitions,
            "votes": self.votes,
            "timeouts": self.timeouts,
            "timerPauses": self.pauses,
            "matchEnd": self.completion,
            "spikeClocks": self.clocks,
        }[family](data)


def _reader(bundle):
    try:
        return _Reader(bundle, _core(bundle))
    except (Invalid, OverflowError, RecursionError, TypeError, KeyError, IndexError):
        raise Invalid("core") from None


def _read(bundle, *, strict, require_review=False):
    reader = _reader(bundle)
    p = bundle["provenance"]
    counts, layers = p["counts"], p["layers"]
    if strict:
        _check("reviewWarnings" not in bundle)
        _check(not set(RESERVED).intersection(counts.keys() | layers.keys()), "unsupported")
        for key, value in p["diagnostics"].items():
            if key in _DIAGNOSTICS:
                family = key.split("_")[1]
                if (type(value) is not int or not 0 <= value <= MAX_SAFE
                        or value and layers.get(family) not in ("partial", "unavailable")):
                    raise Invalid("coverage", family)
    if "review" not in bundle:
        if strict:
            _check(not require_review, "missing")
            # A bridge with no usable outputs may omit the entire opt-in object.
            if set(FAMILIES).intersection(counts.keys() | layers.keys()):
                for family in FAMILIES:
                    _check(layers.get(family) in ("partial", "unavailable") and
                           _integer(counts.get(family)) == 0, "coverage")
            _check(_integer(counts.get("wallVertices", 0)) == 0, "coverage")
        return Result(None, ())
    source = bundle["review"]
    revision = source.get("revision") if type(source) is dict else None
    if type(revision) not in ((int,) if strict else (int, float)) or revision != 1:
        _check(not strict, "revision")
        return Result(None, ((None, "revision"),))
    if strict:
        _check(source.keys() <= {"revision", *FAMILIES}, "unsupported")
    warnings = []
    for family in FAMILIES:
        layer, count = layers.get(family), counts.get(family)
        previous = reader.budget
        if family in source:
            reader.budget = replace(previous)
            reader.lost_link = False
            try:
                rows = reader.parse(family, source[family])
            except Invalid as exc:
                if strict:
                    raise Invalid(exc.reason, family) from None
                reader.budget = previous
                warnings.append((family, exc.reason))
                continue
            reader.review[family] = rows
            n = 1 if family == "matchEnd" else len(rows)
            conflict = (count is not None and count != n or layer == "present" and not n
                        or n and layer in ("empty", "unavailable"))
            if family == "wallPaths":
                vertices = reader.budget.samples - previous.samples
                conflict |= counts.get("wallVertices", vertices) != vertices
                if strict:
                    conflict |= type(counts.get("wallVertices")) is not int
            if strict:
                conflict |= layer == "unavailable"
                conflict |= (family == "ultSteps" and layer != "partial"
                             and any("interrupted" in step for step in rows))
        else:
            n = 0
            conflict = bool(count) or layer == "present"
            if strict:
                conflict |= layer == "empty" and family != "matchEnd"
                conflict |= family == "wallPaths" and (type(counts.get("wallVertices", 0)) is not int
                                                       or counts.get("wallVertices", 0) != 0)
        if conflict or strict and (layer is None or type(count) is not int or count != n):
            warnings.append((family, "coverage"))
        if family in source and reader.lost_link:
            warnings.append((family, "link"))
        if strict and warnings:
            raise Invalid(warnings[0][1], family)
    return Result(reader.review, tuple(warnings), reader.budget.records, reader.budget.samples)


def read_review(bundle: dict) -> Result:
    """Validate the core, then quarantine bad families. Return only copied review data."""
    token = _VIEWER_NUMBERS.set(True)
    try:
        return _read(bundle, strict=False)
    finally:
        _VIEWER_NUMBERS.reset(token)


def validate(bundle: dict, *, require_review=False) -> Result:
    """Require closed producer rows, exact links, complete coverage and matching counts."""
    return _read(bundle, strict=True, require_review=require_review)


@dataclass(frozen=True)
class Observation:
    family: str
    index: int
    child: int | None
    t: int
    reveal: int | None
    display_round: int | None
    seekable: bool


def observations(bundle: dict) -> list[Observation]:
    """Compute spoiler clocks for imported review rows. None withholds an unknown reveal."""
    review = read_review(bundle).review
    if not review:
        return []
    rounds = bundle["rounds"]
    starts = [r["start"] for r in rounds]
    answer = []

    def display(t):
        i = bisect_right(starts, t) - 1
        if i >= 0 and (t < rounds[i]["end"] or i + 1 == len(rounds) and t == rounds[i]["end"]):
            return i + 1
        return None

    def result(n, t):
        boundary = rounds[n - 1].get("post")
        if boundary is None and n < len(rounds):
            boundary = rounds[n]["start"]
        return None if boundary is None else max(t, boundary)

    completion = review.get("matchEnd", {})
    finish = result(len(rounds), completion["t"]) if completion else None
    for family in FAMILIES:
        if family not in review:
            continue
        rows = [review[family]] if family == "matchEnd" else review[family]
        for i, row in enumerate(rows):
            if family == "votes":
                states = row["states"]
                decision = next((s["t"] for s in states if s["code"] == 3), states[-1]["t"])
                for j, state in enumerate(states):
                    t = reveal = state["t"]
                    if completion.get("vote") == i and t >= decision:
                        reveal = max(t, finish) if finish is not None else None
                    answer.append(Observation(family, i, j, t, reveal, display(t), display(t) is not None))
                continue
            t = reveal = row["pieces"][0][0][0] if family == "wallPaths" else row["t"]
            if family == "matchEnd":
                reveal = finish
            elif family == "transitions" and row["phase"] == "result":
                reveal = result(row["r"], t)
            elif family == "spikeClocks":
                reveal = result(display(t), row.get("terminalAt", t))
            answer.append(Observation(family, i, None, t, reveal, row.get("r", display(t)), display(t) is not None))
            if family == "wallPaths":
                for j, window in enumerate(row.get("active", [])):
                    t = window["t"]
                    answer.append(Observation(family, i, j, t, t, display(t), True))
    return sorted(answer, key=lambda item: item.t)


_REVIEW_TOOLS = frozenset(("wall_paths", "match_observations", "ultimate_balance", "item_custody",
                           "ultimate_evidence", "ability_lineage", "effect_phases"))


def _same(a, b):
    """Compare JSON trees including types, list order and the sign of a floating zero."""
    if type(a) is not type(b):
        return False
    if type(a) is list:
        return len(a) == len(b) and all(_same(x, y) for x, y in zip(a, b))
    if type(a) is dict:
        return a.keys() == b.keys() and all(_same(v, b[k]) for k, v in a.items())
    if type(a) is float and a == b == 0:
        return math.copysign(1, a) == math.copysign(1, b)
    return a == b


def _base(bundle):
    # Remove only the review producer's additions. Keep every other provenance field.
    p = bundle["provenance"].copy()
    for group, keys in (("counts", (*FAMILIES, "wallVertices")), ("layers", FAMILIES),
                        ("diagnostics", _DIAGNOSTICS), ("extractors", _REVIEW_TOOLS)):
        if group in p:
            p[group] = {k: v for k, v in p[group].items() if k not in keys}
    core = bundle.copy()
    core.pop("review", None)
    core["provenance"] = p
    return core


def _main_manifest(manifest):
    # Runtime and checkpoint counters legitimately differ between the two decodes.
    m = _mapping(manifest, "quality replay_build").copy()
    m.pop("elapsed_ms", None)
    q = _mapping(m["quality"], "checkpoints_enabled").copy()
    enabled = q.pop("checkpoints_enabled")
    _check(type(enabled) is bool and (enabled or q.get("checkpoints") is None), "main")
    q.pop("checkpoints", None)
    m["quality"] = q
    return m


def check_producer(bundle: dict, core: dict, main_only: dict) -> Result:
    """Compare an enriched export with review-off and independent main-stream controls.

    Use main_control() when optional core readers need layout declarations.
    Only the caller can establish that both controls are from trusted runs.
    """
    result = validate(bundle, require_review=True)
    _check(validate(core).review is None and _same(_base(bundle), core), "changed_core")
    validate(main_only, require_review=True)
    for source in (bundle, main_only):
        p = source["provenance"]
        _check(p["source"] == "vrfkit" and p.get("projection") == "enriched" and
               p["redacted"] is True and p["build"], "producer")
        _check(p["manifest"].get("replay_build") == p["build"], "producer")
        for index, player in enumerate(source["players"], 1):
            _check(player.keys() <= {"id", "label", "agent", "team", "role"}
                   and player["id"] == index and player["label"] == f"Player {index}", "redaction")
    a, b = bundle["provenance"], main_only["provenance"]
    _check(_same(_main_manifest(a["manifest"]), _main_manifest(b["manifest"])), "main")
    _check(a["manifest"]["quality"]["checkpoints_enabled"] is True and
           b["manifest"]["quality"]["checkpoints_enabled"] is False, "main")
    _check(not any(k.startswith("checkpoint_") and n for k, n in (b.get("tables") or {}).items()), "main")
    for k in ("build", "vrfkitVersion", "sampleHz", "roster", "counts", "layers", "tables", "diagnostics"):
        _check((k in a) == (k in b) and _same(a.get(k), b.get(k)), "main")
    for tool in _REVIEW_TOOLS:
        _check(_same(a.get("extractors", {}).get(tool), b.get("extractors", {}).get(tool)), "main")
    # Compare all facts, including unlinked events and same-tick order. Never
    # renumber links or remove a geometry field to make a control agree.
    _check(_same({k: v for k, v in bundle.items() if k != "provenance"},
                 {k: v for k, v in main_only.items() if k != "provenance"}), "main")
    return result


_MAIN_TABLES = ("actors", "events", "fields", "movement", "net_guids", "partials")
_SAVED_TABLES = ("actors", "blocks", "fields", "guid_entries", "net_guids")
_LAYOUTS = {
    "export_groups": "checkpoint_index checkpoint_id ordinal path_name_index group_path declared_slots",
    "export_fields": ("checkpoint_index checkpoint_id group_ordinal path_name_index slot handle "
                      "compatible_checksum rendered_name exported_flag fname_kind fname_base fname_index fname_number"),
}


def _stage_control(export, main, stage, pq):
    a, b = (load(folder / "manifest.json") for folder in (export, main))
    _check(_same(_main_manifest(a), _main_manifest(b)) and
           a["quality"]["checkpoints_enabled"] is True and b["quality"]["checkpoints_enabled"] is False,
           "main")
    _check(not any(f.name.startswith("checkpoint_") for f in main.iterdir()), "main")
    shutil.copyfile(main / "manifest.json", stage / "manifest.json")
    for name in _MAIN_TABLES:
        file = name + ".parquet"
        with (main / file).open("rb") as source, (export / file).open("rb") as expected, (
                stage / file).open("xb") as copy:
            while chunk := source.read(1 << 20):
                _check(chunk == expected.read(len(chunk)), "main_table")
                copy.write(chunk)
            _check(not expected.read(1), "main_table")
    # The main manifest lacks the ClassNetCache slot count. Preserve only
    # declarations, never a saved actor, property, object mapping or block.
    for name in (*_LAYOUTS, *_SAVED_TABLES):
        file = "checkpoint_" + name + ".parquet"
        with pq.ParquetFile(export / file) as source:
            schema = source.schema_arrow
            if name in _LAYOUTS:
                _check(schema.names == _LAYOUTS[name].split(), "layout")
                shutil.copyfile(export / file, stage / file)
            else:
                pq.write_table(schema.empty_table(), stage / file)


@contextmanager
def main_control(export, main_export, *, scratch=None):
    """Private transient, layout-compatible export with zero saved observations."""
    import pyarrow.parquet as pq

    with TemporaryDirectory(dir=scratch) as tmp:
        stage = Path(tmp)
        try:
            _stage_control(Path(export), Path(main_export), stage, pq)
        except Invalid:
            raise
        except (ValueError, OSError, TypeError, OverflowError, KeyError):
            raise Invalid("control") from None
        yield stage


def check_exports(export, main_export, *, pack=None, scratch=None, check_round_trip=False):
    """Run the trusted local vrfview bridge three ways. Keep all bundles private."""
    if pack is None:
        try:
            from vrfview_bridge.pack import pack
        except ImportError:
            raise Invalid("bridge_unavailable") from None
    try:
        with main_control(export, main_export, scratch=scratch) as control:
            tools = Path(__file__).resolve().parent

            def produce(path, review):
                # The bridge uses Python containers such as Counter internally.
                # Validate exactly the JSON representation sent to the viewer.
                packed = pack(path, tools=tools, review=review)
                return _load(io.BytesIO(_serialize(packed)))

            bundle = produce(Path(export), True)
            core = produce(Path(export), False)
            independent = produce(control, True)
            result = check_producer(bundle, core, independent)
            if check_round_trip:
                for doc in (bundle, core, independent):
                    round_trip(doc)
            return result
    except Invalid:
        raise
    except Exception:
        # The external bridge can include paths and replay details in exceptions.
        raise Invalid("bridge") from None


# Keep in sync with gameplay::review::PublicText. These are exact recorded
# tokens, including the historical spelling of the plant label.
REWARDS = (
    "Kill", "Death", "SP1-K3 Inititated", "BombDefused", "GameStart", "OvertimeStart",
    "RoundNumStart", "MissingPlayer(s)", "PistolWinBonus", "WinRound", "LoseRound",
    "StrikeRecovery", "LoseSaveRoundAttacker", "LoseSaveRoundDefender",
)
CEREMONIES = (
    "AceCeremony_C", "CloserCeremony_C", "ClutchCeremony_C", "DefaultCeremony_C",
    "FlawlessCeremony_C", "TeamAceCeremony_C", "ThriftyCeremony_C",
)


def _public(value, choices):
    if type(value) is str:
        return next((label for label in choices if value == label), None)
    return None


def project_gameplay_text(gameplay: dict) -> dict:
    """Return only allowlisted labels, preserving positions and missing reward coverage."""
    _mapping(gameplay, "rounds")
    rewards = gameplay.get("rewards")
    return {
        "reward_names": None if rewards is None else [
            _public(_mapping(row).get("reward_name"), REWARDS) for row in _array(rewards)
        ],
        "ceremonies": [_public(_mapping(row).get("ceremony"), CEREMONIES)
                       for row in _array(gameplay["rounds"])],
    }


def _load(stream):
    try:
        if stream.read(2) == b"\x1f\x8b":
            stream.seek(0)
            with gzip.GzipFile(fileobj=stream) as unpacked:
                raw = unpacked.read(MAX_BYTES + 1)
        else:
            stream.seek(0)
            raw = stream.read(MAX_BYTES + 1)
        _check(len(raw) <= MAX_BYTES, "limit")
        return strict_json_loads(raw.decode("utf-8"), preserve_negative_zero=True)
    except Invalid:
        raise
    except (ValueError, OSError, EOFError, OverflowError, zlib.error):
        raise Invalid("input") from None


def load(path) -> dict:
    """Read plain or gzip UTF-8 JSON. Duplicate keys and nonfinite numbers are invalid."""
    try:
        with Path(path).open("rb") as stream:
            return _load(stream)
    except (OSError, ValueError) as exc:
        if isinstance(exc, Invalid):
            raise
        raise Invalid("input") from None


def _serialize(bundle):
    try:
        plain = json.dumps(bundle, separators=(",", ":"), allow_nan=False, ensure_ascii=False).encode()
    except (TypeError, ValueError, RecursionError):
        raise Invalid("encoding") from None
    _check(len(plain) <= MAX_BYTES, "limit")
    return plain


def round_trip(bundle: dict) -> Result:
    """Recheck the entire document after both JSON and gzip serialization."""
    checked = validate(bundle)
    plain = _serialize(bundle)
    for document in (plain, gzip.compress(plain, compresslevel=5, mtime=0)):
        copy = _load(io.BytesIO(document))
        _check(_same(bundle, copy) and validate(copy) == checked, "round_trip")
    return checked


class _Parser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "Invalid arguments. Use --help for usage.\n")


def main(argv=None):
    cli = _Parser(prog="review_v1_contract.py", description=__doc__, allow_abbrev=False)
    cli.add_argument("input", help="vrfview JSON or gzip, gameplay JSON, or checkpoint export with --check-exports")
    cli.add_argument("--require-review", action="store_true", help="reject a missing optional review")
    cli.add_argument("--inspect", action="store_true", help="import policy with per-family quarantine")
    cli.add_argument("--core", help="same enriched export packed without review")
    cli.add_argument("--main-only", help="same recording packed with review from a checkpoint-free export")
    cli.add_argument("--check-exports", type=Path, metavar="MAIN_EXPORT",
                     help="run the installed vrfview bridge on the input export and an independent main export")
    cli.add_argument("--round-trip", action="store_true", help="also check plain and gzip serialization")
    cli.add_argument("--gameplay-text", action="store_true", help="project just public reward and ceremony labels")
    args = cli.parse_args(argv)
    if ((args.core is None) != (args.main_only is None)
            or args.check_exports is not None and (args.inspect or args.gameplay_text or args.core is not None)
            or args.inspect and (args.require_review or args.core is not None or args.round_trip)
            or args.gameplay_text and (args.inspect or args.require_review or args.core is not None or args.round_trip)):
        cli.error("")
    try:
        document = load(args.input) if args.check_exports is None else None
        if args.gameplay_text:
            report = project_gameplay_text(document)
        else:
            if args.check_exports is not None:
                result = check_exports(args.input, args.check_exports, check_round_trip=args.round_trip)
            elif args.inspect:
                result = read_review(document)
            elif args.core is not None:
                result = check_producer(document, load(args.core), load(args.main_only))
            else:
                result = validate(document, require_review=args.require_review)
            if args.round_trip and args.check_exports is None:
                round_trip(document)
            report = {
                "review": result.review is not None,
                "records": result.records,
                "samples": result.samples,
                "warnings": [{"family": family, "reason": reason} for family, reason in result.warnings],
            }
    except Invalid as exc:
        print(f"Review check failed ({exc}).", file=sys.stderr)
        return 1
    print(json.dumps(report, allow_nan=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
