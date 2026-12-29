"""Validate the viewer envelope before resolving any optional review links."""

from __future__ import annotations

import re
from bisect import bisect_right

from ..core.privacy import TEAMS
from .checks import (
    Numbers,
    array,
    check,
    fields,
    finite,
    label,
    number,
    point,
    token,
    unique,
)
from .models import EVENTS, LAYERS, MAX_SAFE, Bundle, Invalid

_ARMOR = (None, "Heavy", "Light", "Plasma")
_SLOTS = (3, 4, 5, 9)
_ASSISTS = (
    "Smoke",
    "Blind",
    "Reveal",
    "Heal",
    "Suppression",
    "CombatBuff",
    "Slow",
    "Concussion",
    "Resurrection",
    "Detain",
    "Decay",
    "Vulnerable",
)
_VALUES = (
    "hp",
    "overheal",
    "armor",
    "regenPool",
    "credits",
    "ult",
    "amount",
    "taken",
    "ammo",
    "seconds",
    "burst",
    "slot",
)


def _metadata(value: object, depth: int = 0) -> None:
    check(depth <= 64)
    if type(value) is dict:
        for k, v in value.items():
            check(type(k) is str)
            _metadata(v, depth + 1)
    elif type(value) is list:
        for v in value:
            _metadata(v, depth + 1)
    elif value is not None and type(value) not in (str, bool):
        finite(value)


def _provenance(p: dict) -> None:
    fields(p, "source build vrfkitVersion redacted notes manifest layers counts diagnostics")
    _metadata(p)
    for key in ("source", "build", "vrfkitVersion"):
        if key == "source" or p[key] is not None:
            label(p[key])
    check(type(p["redacted"]) is bool and all(type(item) is str for item in array(p["notes"])))
    fields(p["manifest"])
    fields(p.get("extractors", {}))
    token(p.get("roster", "players"), ("players", "actors"))
    check(finite(p.get("sampleHz", 0)) >= 0)
    for layer in fields(p["layers"]).values():
        token(layer, LAYERS)
    for section in ("counts", "diagnostics", "tables"):
        if section != "tables" or p.get(section) is not None:
            for value in fields(p[section]).values():
                finite(value)


class Core:
    def __init__(self, bundle: Bundle, *, inspect: bool = False) -> None:
        self.numbers = Numbers(inspect)
        self.integer = self.numbers.integer
        self.players: dict[int, str | None] = {}
        try:
            fields(bundle, "format version map players rounds tracks events states provenance")
            check(bundle["format"] == "vrfview" and self.integer(bundle["version"]) == 1)
            level = fields(bundle["map"], "name")
            label(level["name"])
            if "url" in level:
                label(level["url"])
            self._roster(array(bundle["players"]))
            self.rounds = array(bundle["rounds"])
            check(self.players and self.rounds and array(bundle["tracks"]))
            self._rounds()
            self.starts = tuple(row["start"] for row in self.rounds)
            self._tracks(bundle["tracks"])
            self.events = bundle["events"]
            self.states = bundle["states"]
            self._timeline(self.events, events=True)
            self._timeline(self.states, events=False)
            _provenance(bundle["provenance"])
        except (ValueError, LookupError, TypeError, OverflowError, RecursionError, AttributeError):
            raise Invalid("core") from None

    def person(self, value: object) -> int:
        index = self.integer(value)
        check(index in self.players)
        return index

    def segment(self, stamp: int, *, required: bool = True) -> int | None:
        index = bisect_right(self.starts, self.integer(stamp)) - 1
        if index >= 0:
            end = self.rounds[index]["end"]
            if stamp < end or (stamp == end and index == len(self.rounds) - 1):
                return index
        check(not required)
        return None

    def _roster(self, rows: list) -> None:
        for item in rows:
            fields(item, "id label agent team")
            key = self.integer(item["id"])
            check(key and key not in self.players and item["team"] in (*TEAMS, None))
            label(item["label"])
            if item["agent"] is not None:
                label(item["agent"])
            if "role" in item:
                label(item["role"])
            self.players[key] = item["team"]

    def _rounds(self) -> None:
        previous = 0
        for n, row in enumerate(self.rounds, 1):
            fields(row, "number start end")
            start, end = self.integer(row["start"]), self.integer(row["end"])
            check(self.integer(row["number"]) == n and previous <= start < end)
            previous = end
            check(start <= self.integer(row.get("live", start)) <= self.integer(row.get("post", end)) <= end)
            for key in ("winner", "attack"):
                if key in row:
                    token(row[key], TEAMS)
            if "result" in row:
                label(row["result"])
            if "sourceNumber" in row:
                self.integer(row["sourceNumber"])
            if "sourceBase" in row:
                check(n == 1)
                self.integer(row["sourceBase"], 1)
            flags = (row.get("scoreAward", False), row.get("hasPlayedResult", False))
            check(all(type(v) is bool for v in flags) and not all(flags))
            seen: set[int] = set()
            if "loadouts" in row:
                check("live" in row)
            for item in array(row.get("loadouts", [])):
                fields(item, "p primary sidearm armorType")
                unique(seen, self.person(item["p"]))
                for key in ("primary", "sidearm"):
                    if item[key] is not None:
                        label(item[key])
                check(item["armorType"] in _ARMOR)
            tactics = fields(row.get("tactics", {}))
            for key in ("firstHit", "firstKill"):
                if key in tactics:
                    opening = fields(tactics[key], "t p target")
                    check(start <= self.integer(opening["t"]) < end + (n == len(self.rounds)))
                    check(self.person(opening["p"]) != self.person(opening["target"]))
            for clutch in array(tactics.get("clutches", [])):
                fields(clutch, "t p against")
                self.person(clutch["p"])
                check(0 < self.integer(clutch["against"]) < len(self.players))
                check(start <= self.integer(clutch["t"]) < self.integer(clutch.get("end", end)) <= end)
                check(type(clutch.get("won", False)) is bool)

    def _tracks(self, tracks: list) -> None:
        tracked: set[int] = set()
        for row in tracks:
            fields(row, "p samples")
            unique(tracked, self.person(row["p"]))
            samples = row["samples"]
            self.numbers.samples(samples, 6)
            offset = 6
            for t in array(row.get("cuts", [])):
                self.integer(t)
                while offset < len(samples) and samples[offset] < t:
                    offset += 6
                check(offset < len(samples) and samples[offset] == t)
                offset += 6
            last = samples[0]
            for gap in array(row.get("gaps", [])):
                check(self.integer(gap) > last)
                last = gap

    def _timeline(self, rows: list, *, events: bool) -> None:
        for row in self.numbers.ordered(rows):
            if not events or "p" in row:
                self.person(row.get("p"))
            if "weapon" in row and (events or row["weapon"] is not None):
                label(row["weapon"])
            check(row.get("armorType") in _ARMOR)
            if events:
                self._event(row)
            else:
                check(row.get("temporary") in (None, "instant", "down"))
                check(type(row.get("ultReady", False)) is bool)
                check(row.get("equippedSlot", 3) in _SLOTS)
                check(row.get("reloading") is None or type(row["reloading"]) is bool)
                for key in ("magazineAmmo", "reserveAmmo"):
                    if row.get(key) is not None:
                        self.integer(row[key])
                if "assists" in row:
                    finite(row["assists"])
            for key in _VALUES:
                if key not in row:
                    continue
                if row[key] is None and (
                    key in ("armor", "regenPool")
                    or key == "seconds"
                    and row.get("kind") in ("fuse", "progress")
                ):
                    continue
                finite(row[key])

    def _geometry(self, row: dict, kind: str) -> None:
        t = row["t"]
        if "end" in row:
            check(self.integer(row["end"]) >= t)
        for key in ("at", "vector"):
            if key in row:
                point(row[key])
        if "motion" in row:
            cursor = row.get("targeting") == "cursor"
            end = self.integer(row.get("end")) - cursor if cursor or row.get("projectile") else MAX_SAFE
            self.numbers.samples(row["motion"], 4, t, end)
        for key in ("radius", "referenceRadius"):
            if key in row:
                check(number(row[key]) > 0)
        for v in array(row.get("points", [])):
            point(v, 2)
        if "times" in row:
            check("points" in row and len(row["points"]) == len(array(row["times"])))
            for time in row["times"]:
                self.integer(time)
        if "segments" in row:
            check(kind == "wall")
            for segment in array(row["segments"]):
                fields(segment, "t points")
                check(t <= self.integer(segment["t"]) <= self.integer(segment.get("end", MAX_SAFE)))
                check(len(array(segment["points"])) == 2)
                for v in segment["points"]:
                    point(v, 2)
        if "wallPath" in row:
            check(kind == "wall" and row.get("estimate") and "points" in row)
            check(row["wallPath"] == "centerline" or row["wallPath"] == "planned" and len(row["points"]) == 2)
        if "emptyPatch" in row:
            check(kind == "ground" and row["emptyPatch"] is True)
            check(row.keys().isdisjoint(("radius", "referenceRadius", "points")))
        if "fadeAt" in row:
            check(t <= self.integer(row["fadeAt"]) <= row.get("end", MAX_SAFE))

    def _event(self, row: dict) -> None:
        kind = token(row.get("kind"), EVENTS)
        for name in ("target", "caster", "credit"):
            if name in row:
                self.person(row[name])
        check(("caster" not in row or kind == "revive") and ("credit" not in row or kind == "damage"))
        for key in ("active", "lethal", "head", "wallbang", "estimate", "zoomed", "postPlant"):
            check(type(row.get(key, False)) is bool)
        self._geometry(row, kind)
        if "assists" in row:
            check(kind == "kill")
            for row_assist in array(row["assists"]):
                self.person(fields(row_assist, "p")["p"])
                if "kind" in row_assist:
                    token(row_assist["kind"], _ASSISTS)
        if "hitRegion" in row or "zoomed" in row:
            check(kind in ("kill", "damage"))
        if "hitRegion" in row:
            region = token(row["hitRegion"], ("normal", "head", "legs"))
            check("head" not in row or row["head"] == (region == "head"))
        if "tradeMs" in row:
            check(kind == "kill" and self.integer(row["tradeMs"], 5000) > 0)
        check("postPlant" not in row or kind == "kill")
        if "extraVectors" in row:
            check(kind == "shot" and "vector" in row and len(array(row["extraVectors"])) <= 14)
            for v in row["extraVectors"]:
                point(v)
        if "projectileCount" in row:
            check(kind == "shot")
            self.integer(row["projectileCount"])
        if "site" in row:
            label(row["site"])
        for key, pattern in (("specKey", r"[A-Za-z0-9_.-]{1,48}"), ("effectAgent", r"[A-Za-z]{2,24}")):
            if key in row:
                check(type(row[key]) is str and re.fullmatch(pattern, row[key]))
        if "section" in row:
            if row["section"] is not None:
                self.integer(row["section"], 2)
            check(kind == "progress" or kind == "defusing" and row["section"] == 1)
        if "viaProxy" in row:
            check(
                row["viaProxy"] == "Wingman" and kind in ("carry", "planting", "plant", "defusing", "defuse")
            )
        if "outcome" in row:
            token(
                row["outcome"],
                ("planted", "cancelled", "superseded", "open_at_end", "completed", "bomb_closed"),
            )
        styles = row.keys() & {"targeting", "summon", "projectile"}
        if styles:
            check(kind == "ability" and "at" in row and len(styles) == 1)
        if "summon" in row:
            check(row["summon"] is True and row.get("slot") in _SLOTS and "end" in row)
        if "projectile" in row:
            check(row["projectile"] is True and "motion" in row and row.get("end", 0) > row["t"])
            check(row.get("slot", 3) in _SLOTS)
        if "targeting" in row:
            style = token(row["targeting"], ("single", "multi", "cursor"))
            check("p" in row and row.get("slot") in (5, 9))
            check(style == "multi" or "points" not in row)
            check(style == "cursor" or "motion" not in row)
            check(style != "cursor" or row.get("end", 0) > row["t"])
        if "openedAt" in row:
            check(row.get("summon") and self.integer(row["openedAt"]) <= row["t"])
