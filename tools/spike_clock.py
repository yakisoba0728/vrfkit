"""Summarize a timed bomb's clock and corroborate explicit terminal calls."""
from __future__ import annotations

import math
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass

from domain_lifetimes import lifetime_index
from spike_calls import DONE, EXPLODE, PLANT, omitted_site
from wire_bits import valid_window

COUNTS = ("clock samples", "unreadable clock samples", "clock ties", "clock increases",
          "plants without a clock", "plants without an initialization write",
          "plants with a positive last clock", "plants with no confirmed terminal call",
          "plants with a confirmed explosion", "plants with a confirmed defuse",
          "explosion calls without a matching plant", "explosion clock errors above 16 ms")


@dataclass(slots=True)
class Clock:
    samples: int = 0
    unreadable: int = 0
    first_ms: int | None = None
    first_s: float | None = None
    minimum_s: float | None = None
    last_ms: int | None = None
    last_s: float | None = None
    ties: int = 0
    increases: int = 0
    initialization_writes: int = 0
    initialized: bool | None = None

    def observe(self, row):
        """A damaged sample interrupts adjacent comparisons and invalidates the tail."""
        value, time = row["value"], row["time_ms"]
        if row["field_name"] == "BombInitializeComplete":
            self.initialization_writes += 1
            self.initialized = value if valid_window(row["raw_bits"], row["bit_count"], 1) else None
            return
        self.samples += 1
        if not valid_window(row["raw_bits"], row["bit_count"], 64) or value is None:
            self.unreadable += 1
            self.last_ms = self.last_s = None
            return
        if self.samples == 1:
            self.first_ms, self.first_s = time, value
        if self.last_s is not None:
            self.ties += value == self.last_s
            self.increases += value > self.last_s
        if self.minimum_s is None or self.minimum_s > value:
            self.minimum_s = value
        self.last_ms, self.last_s = time, value


def _site_matches(call, observed):
    params = call["params"]
    if set(params) == {""}:
        return observed is None and omitted_site(params[""])
    return set(params) == {"PlantSite"} and observed in (1, 2) and params["PlantSite"] == observed


def _position(call):
    return call["time_ms"], call["packet_id"], call["order"]


def _terminals(plant, bomb, history, index, by_time):
    start, = by_time[PLANT, plant["end_time_ms"]]
    candidates = []
    if index < len(history) and history[index][1] == "close":
        end = history[index][0][0]
        for call in by_time[EXPLODE, end]:
            if plant["site_source"] in ("rpc", "both", "property", "omitted") and _site_matches(
                    call, plant["observed_site_index"]):
                candidates.append(call)
    if bomb.get("completed"):
        _, attempt = bomb["completed"]
        for call in by_time[DONE, attempt["end_time_ms"]]:
            if (set(call["params"]) == {"DefusingCharacter"} and attempt["bomb_has_been_defused"]
                    and attempt["defuser_net_guid"]
                    and attempt["defuser_net_guid"] == call["params"].get("DefusingCharacter")):
                candidates.append(call)
    return [c for c in candidates if c["key"][:2] == start["key"][:2] and all(c["key"][:2])
            and _position(c) > _position(start) and lifetime_index(history, _position(c)) == index]


def attach(plants, calls, bombs, events, counts):
    """A close alone cannot distinguish an explosion from a round or recording end."""
    by_time = defaultdict(list)
    for call in calls:
        if call["rpc"] in (PLANT, EXPLODE, DONE):
            by_time[call["rpc"], call["time_ms"]].append(call)
    exploded = sum(c["rpc"] == EXPLODE for c in calls)
    observed = {}
    claims = Counter()
    for i, plant in enumerate(plants):
        key = plant.pop("_lifetime", None)
        plant["clock"] = None
        if not key:
            continue
        guid, index = key
        history = events[guid]
        bomb = bombs.get(key, {})
        clock = bomb.get("clock") or Clock()
        counts["clock samples"] += clock.samples
        counts["unreadable clock samples"] += clock.unreadable
        counts["clock ties"] += clock.ties
        counts["clock increases"] += clock.increases
        counts["plants without a clock"] += clock.samples == clock.unreadable
        counts["plants without an initialization write"] += not clock.initialization_writes
        counts["plants with a positive last clock"] += clock.last_s is not None and clock.last_s > 0
        plant["clock"] = {**asdict(clock), "terminal": None, "terminal_ms": None,
                          "delay_after_last_sample_ms": None, "explosion_clock_error_ms": None}
        matches = _terminals(plant, bomb, history, index, by_time)
        claims.update(c["order"] for c in matches)
        if len(matches) == 1:
            observed[i] = matches[0]
    for i, plant in enumerate(plants):
        if plant["outcome"] != "planted":
            continue
        call = observed.get(i)
        if not call or claims[call["order"]] != 1:
            counts["plants with no confirmed terminal call"] += 1
            continue
        clock = plant["clock"]
        explosion = call["rpc"] == EXPLODE
        counts["plants with a confirmed explosion" if explosion else "plants with a confirmed defuse"] += 1
        clock["terminal"] = "exploded" if explosion else "defused"
        clock["terminal_ms"] = call["time_ms"]
        if clock["last_ms"] is not None:
            delay = call["time_ms"] - clock["last_ms"]
            clock["delay_after_last_sample_ms"] = delay
            if explosion:
                error = delay - 1000 * clock["last_s"]
                if math.isfinite(error):
                    clock["explosion_clock_error_ms"] = error
                counts["explosion clock errors above 16 ms"] += abs(error) > 16
    counts["explosion calls without a matching plant"] = exploded - counts["plants with a confirmed explosion"]
