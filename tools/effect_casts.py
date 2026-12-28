"""Independent cast, click and actor-spawn evidence for effect contexts.

The optional context word never selects a cast or breaks a tie. Several
classes supplied counterexamples to reading it as a universal cast index.
"""
from __future__ import annotations

from bisect import bisect_right
from collections import defaultdict
from contextlib import closing
from itertools import groupby
import math
import struct

from export_scan import is_u32
from movement_evidence import Actors
from wire_bits import WireError, iter_text_matches

ACTOR_COLUMNS = ("event", "actor_net_guid", "class_path", "time_ms", "packet_id", "spawn_x", "spawn_y", "spawn_z")

# The classes on which the map-to-effect location relation was measured.
SMOKES = {"Ability_Smonk_E_MapTargetSmokeV2_C", "Ability_Iris_E_MT_Smoke_Production_C",
          "Ability_Sarge_4_MapTargetSmoke_Production_C"}
CLICK_MS = 3000
SPAWN_MS = 20000
CAST_COLUMNS = ("component_actor_net_guid", "slot", "round", "round_phase", "cast_time",
                "cast_x", "cast_y", "cast_z", "first_seen_ms", "last_seen_ms", "effect_locations")


def _valid_axis(value):
    return type(value) in (int, float) and abs(value) <= 1e37


def _precedes(write, ordinal, at):
    return (write is not None and write["physical_row_ordinal"] < ordinal
            and write["time_ms"] <= at["time_ms"] and write["packet_id"] <= at["packet_id"])


def _prior_owner(owner, value, ordinal, at):
    return (owner and is_u32(owner["value"]) and owner["value"] and owner["value"] == value
            and _precedes(owner, ordinal, at))


def spawn_axis(value):
    """Spawn coordinates use a divisor of ten, then export to binary32.
    Round half away from zero. A nearby binary32 value is not a match."""
    if not _valid_axis(value):
        raise WireError("invalid_effect_location")
    units = math.floor(abs(value) * 10 + 0.5)
    return struct.unpack("<f", struct.pack("<f", math.copysign(units / 10, value)))[0]


def xyz(point):
    return tuple(point[k] for k in "xyz")


class Timeline(Actors):
    """Dynamic actor lifetimes with original spawn positions and round boundaries."""

    def __init__(self, actors, events):
        super().__init__(actors, optional_channel=True)
        self.starts = {}
        for event in events:
            time, number = event["time1"], event["word0"]
            if event["group"] == "roundStarted":
                if not is_u32(number) or not is_u32(time) or self.starts.setdefault(time, number) != number:
                    raise WireError("round_boundary")
        self.times = sorted(self.starts)

    @classmethod
    def read(cls, export):
        with closing(iter_text_matches(export / "events.parquet", ["time1", "word0"], group="roundStarted")) as rows:
            timeline = cls((), (event for _, event in rows))
        with closing(iter_text_matches(export / "actors.parquet", ACTOR_COLUMNS, optional=("channel_index",),
                                       event=("open", "close", "dormant"))) as rows:
            for ordinal, row in rows:
                timeline.add(ordinal, row)
        return timeline

    def current(self, time):
        i = bisect_right(self.times, time)
        return self.starts[self.times[i - 1]] if i else None

    def actor(self, guid):
        if not is_u32(guid) or guid in self.conflicts:
            return None
        return self.opens.get(guid)


class CastIndex:
    """Links use positions and independently observed actor/round membership."""

    def __init__(self, casts):
        self.casts = []
        self.points = []
        self.by_map = defaultdict(list)
        self.by_spawn = defaultdict(list)
        self.by_history = defaultdict(list)
        self.by_slot = defaultdict(list)
        for i, cast in enumerate(casts):
            record = {"cast_index": i, **{k: cast[k] for k in CAST_COLUMNS},
                      "first_source": cast.get("first_source"), "location_sources": cast.get("location_sources", ()),
                      "location_history": cast.get("location_history", ()),
                      "map_point_indices": [], "slot_order": None, "order_evidence": None}
            self.casts.append(record)
            source = record["component_actor_net_guid"]
            self.by_slot[source, record["round"], record["slot"]].append(i)
            for j, loc in enumerate(record["effect_locations"]):
                if not loc:
                    continue
                pos = xyz(loc)
                spawn = tuple(map(spawn_axis, pos))
                if any(spawn):
                    self.by_spawn[source, spawn].append((i, j))
                if record["slot"] == 5:
                    self.by_map[source, record["round"], pos].append((i, j))
            # Distinct raw writes at one index can round to the same spawn.
            observed = set()
            for j, location in enumerate(record["location_history"]):
                spawn = tuple(map(spawn_axis, xyz(location["position"])))
                key = location["location_index"], spawn
                if any(spawn) and key not in observed:
                    self.by_history[source, spawn].append((i, j))
                    observed.add(key)

    def click(self, click_index, call, owner):
        if call["ability"] not in SMOKES:
            return
        for j, position in enumerate(call["locations"]):
            point = {k: call[k] for k in ("ability", "actor_net_guid", "owner_net_guid", "component_net_guid",
                                         "time_ms", "packet_id", "source_row_ordinal", "round_number",
                                         "kind", "locations_source")}
            point.update(point_index=len(self.points), click_index=click_index, location_index=j,
                         location_count=len(call["locations"]), position=position, owner=owner,
                         cast_index=None, effect_location_index=None)
            self.points.append(point)
            if not _prior_owner(owner, call["owner_net_guid"], call["source_row_ordinal"], call):
                point["status"] = "owner_unverified"
                continue
            if call["locations_source"] not in (
                    "typed row", "child rows and window agree", "recovered ClassNetCache"):
                point["status"] = "unverified_location"
                continue
            if not position or not all(map(_valid_axis, xyz(position))):
                point["status"] = "missing_location"
                continue
            x, y, z = xyz(position)
            candidates = self.by_map.get((owner["value"], call["round_number"], (x, y, z + 65.0)), ())
            hits = [(a, b) for a, b in candidates
                    if abs(self.casts[a]["first_seen_ms"] - call["time_ms"]) <= CLICK_MS]
            if len(hits) != 1:
                point["status"] = "ambiguous" if hits else "unmatched"
                continue
            (cast, loc), = hits
            point.update(cast_index=cast, effect_location_index=loc, status="linked")
            self.casts[cast]["map_point_indices"].append(point["point_index"])

    def order(self):
        """Observed order per pawn, round and slot. CastTime is phase-relative.
        For a tie require a bijection with one whole multi-location click."""
        def clock(i):
            cast = self.casts[i]
            return cast["round_phase"], cast["cast_time"]

        for sequence in self.by_slot.values():
            if any(None in clock(i) for i in sequence):
                continue
            start = 0
            for _, elements in groupby(sorted(sequence, key=clock), key=clock):
                tied = list(elements)
                if len(tied) == 1:
                    self.casts[tied[0]].update(slot_order=start, order_evidence="phase_time")
                else:
                    self._order_tie(tied, start)
                start += len(tied)

    def _order_tie(self, tied, start):
        matches = []
        for i in tied:
            candidate = [self.points[j] for j in self.casts[i]["map_point_indices"]
                         if self.points[j]["kind"] == "multi" and self.points[j]["location_count"] == len(tied)]
            if len(candidate) != 1:
                return
            matches.extend(candidate)
        if (len({m["click_index"] for m in matches}) != 1
                or {m["location_index"] for m in matches} != set(range(len(tied)))):
            return
        for m in matches:
            cast = self.casts[m["cast_index"]]
            cast.update(slot_order=start + m["location_index"], order_evidence="multi_click",
                        order_point_index=m["point_index"])

    def find(self, source, opening, *, history=False):
        position = tuple(opening["spawn_" + k] for k in "xyz")
        if not all(map(_valid_axis, position)):
            return []
        lookup = self.by_history if history else self.by_spawn
        return [(i, j) for i, j in lookup.get((source, position), ())
                if abs(self.casts[i]["first_seen_ms"] - opening["time_ms"]) <= SPAWN_MS]

    def word_checks(self, cast, opened_ms, first_update_ms, word):
        """Compare the word with three counts, after matching independently.

        First transmission can lag the cast. Keep every index in the report's
        original order and do not break same-tick ties across streams.
        """
        slot = self.by_slot[cast["component_actor_net_guid"], cast["round"], cast["slot"]]

        def sample(limit):
            seen = [i for i in slot if self.casts[i]["first_seen_ms"] <= limit]
            check = word == len(seen) - 1 if seen and word is not None else None
            return {"cast_indices": seen, "matches_count_minus_one": check}

        return {"before_open": sample(opened_ms - 1), "through_open": sample(opened_ms),
                "through_first_update": sample(first_update_ms)}


def _loadout(inventory, source, item, slot, first):
    """Require one occurrence of the associated item before the first change."""
    binding = inventory.slots.get((source, slot))
    if not binding or not binding[2]:
        return "missing_slot"
    contents = inventory.items.get((source, binding[2]))
    if not contents:
        return "missing_contents"
    choices = [k for k, (_, guid) in enumerate(contents[2]) if guid == item]
    if len(choices) != 1:
        return "ambiguous_item" if choices else "slot_disagreement"
    (k,) = choices
    witness = inventory.lookup(source, slot, k, at=(first["time_ms"], first["packet_id"]))
    if (witness["status"] != "observed"
            or max(witness["contents_row_ordinal"], witness["slot_row_ordinal"]) >= first["physical_row_ordinal"]):
        return "inventory_order"
    return k, witness


def _candidate(cast, hits, first, active, *, history=False):
    """Record which matching observations preceded the first effect change."""
    ordinal = first["physical_row_ordinal"]
    locations = [j for _, j in hits]
    if history:
        key = "location_history_indices"
        stamps = (cast["location_history"][j]["first_source"] for j in locations)
    else:
        key = "effect_location_indices"
        stamps = (cast["location_sources"][j] for j in locations if j < len(cast["location_sources"]))
    prior_cast = _precedes(cast["first_source"], ordinal, first)
    prior_point = any(_precedes(stamp, ordinal, first) for stamp in stamps)
    return {"cast_index": cast["cast_index"], key: locations,
            "active_by_packet": active, "cast_preceding": prior_cast, "location_preceding": prior_point,
            "observed_before": active and prior_cast and prior_point}


def associate(index, timeline, inventory, owner, record):
    """Separate time-bounded single-cast evidence from an unambiguous packet-level link."""
    source = record["source_net_guid"]
    causer = record["causer_net_guid"]
    item = record["associated_net_guid"]
    first = record["updates"][0]
    record.update(final_candidate=None, history_candidate=None)
    opened = timeline.actor(causer)
    if not opened or not timeline.actor(item) or not timeline.actor(source):
        return "unresolved_actor"
    record["causer_spawn"] = {key: opened[key] for key in ("physical_row_ordinal", *ACTOR_COLUMNS)}
    observations = record["updates"]
    closed = timeline.closes.get(causer)
    if any(not is_u32(v["time_ms"]) or v["time_ms"] < opened["time_ms"]
           or closed and closed["time_ms"] < v["time_ms"] for v in observations):
        return "outside_actor_interval"
    active = all(timeline.at(causer, v) for v in observations)
    strict = None if active else "outside_actor_interval"
    hits = index.find(source, opened)
    history = index.find(source, opened, history=True)
    if len(hits) != 1:
        strict = strict or ("ambiguous_location" if hits else "unmatched_location")
    candidates = hits or history
    if len({i for i, _ in candidates}) != 1:
        return strict
    i, j = candidates[0]
    cast = index.casts[i]
    number = timeline.current(opened["time_ms"])
    if (number is None or number != cast["round"]
            or not all(timeline.current(v["time_ms"]) == number for v in observations)):
        return strict or "round_disagreement"
    record["item_owner"] = owner
    if not _prior_owner(owner, source, first["physical_row_ordinal"], first):
        return strict or "owner_unverified"
    checked = _loadout(inventory, source, item, cast["slot"], first)
    if isinstance(checked, str):
        return strict or checked
    k, witness = checked
    record.update(item_index=k, inventory=witness)
    if hits:
        record["final_candidate"] = _candidate(cast, hits, first, active)
    if history and all(other == i for other, _ in history):
        record["history_candidate"] = _candidate(cast, history, first, active, history=True)
    if strict:
        return strict
    order = cast["slot_order"]
    if cast["order_evidence"] == "multi_click" and index.points[cast["order_point_index"]]["actor_net_guid"] != item:
        order = None
    word = record["extra_word"]
    points = [n for n in cast["map_point_indices"] if index.points[n]["actor_net_guid"] == item
              and index.points[n]["effect_location_index"] == j]
    record.update(cast_index=i, effect_location_index=j, map_point_indices=points, slot_order=order,
                  word_checks=index.word_checks(cast, opened["time_ms"], first["time_ms"], word),
                  word_matches_order=word == order if word is not None and order is not None else None)
    return "linked"
