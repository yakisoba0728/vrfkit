"""Summarize a timed bomb's clock and corroborate explicit terminal calls."""
from __future__ import annotations

import math
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass
from operator import itemgetter

from domain_lifetimes import lifetime_index
from movement_evidence import Actors
from replication_schema import main_declarations
from spike_calls import BOMB, DONE, EXPLODE, PLANT, empty_parameters
from wire_bits import WireError, check_typed_column, same_coordinates, valid_window

COUNTS = ("clock samples", "unreadable clock samples", "clock ties", "clock increases",
          "plants without a clock", "plants without an initialization write",
          "plants with a positive last clock", "plants with no confirmed terminal call",
          "plants with a confirmed explosion", "plants with a confirmed defuse",
          "explosion calls without a matching plant", "explosion clock errors above 16 ms")
_position = itemgetter("time_ms", "packet_id", "order")
TIMER = "TimeRemainingToExplode"
BEEP = "MulticastBeep"
TICK = BEEP + ".BombTickState"
CACHE = BOMB + "_ClassNetCache"
PARENT = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:" + BEEP
TICK_DECL = ("BombTickState", 1266963872)
BEEP_COUNTS = ("calls", "bombs", "omitted", "explicit_zero", "explicit_1", "explicit_2", "explicit_3",
               "explicit_4", "unknown_code", "initial_explicit", "reverse_step", "skipped_step",
               "intervals", "clock_unbracketed", "clock_missing", "nearest_same_ms", "nearest_same_packet",
               "nearest_not_decreasing", "band_miss")


class Beeps:
    """Link calls to the immediately surrounding clocks on the same bomb."""

    def __init__(self, declared, actors):
        self.declared, self.actors = declared, actors
        self.records = []
        self.counts = Counter(dict.fromkeys(BEEP_COUNTS, 0))
        self.pending = defaultdict(list)
        self.timers, self.previous, self.last = {}, {}, {}

    @classmethod
    def read(cls, export, manifest):
        return cls(main_declarations(manifest, paths=(BOMB, CACHE, PARENT)), Actors.read(export))

    def _actor(self, i, row):
        a, ms, packet = row["actor_net_guid"], row["time_ms"], row["packet_id"]
        opened = self.actors.on_channel(row)
        if (not opened or opened["class_path"] != BOMB or row["object_net_guid"] is not None
                or a & 1 or not same_coordinates(row, row)):
            raise WireError("beep_owner")
        if a in self.last:
            prior, t, p = self.last[a]
            if i <= prior or ms < t or packet < p:
                raise WireError("beep_order")
        self.last[a] = i, ms, packet
        return a

    def clock(self, i, row):
        a = self._actor(i, row)
        if (row["group_path"] != BOMB or row["handle"] != 15
                or (row["field_name"], row["compatible_checksum"]) != (TIMER, 513457490)
                or self.declared.get(BOMB, {}).get(15) != (TIMER, 513457490)
                or not valid_window(row["raw_bits"], row["bit_count"], 64) or row["value"] is None):
            raise WireError("beep_clock")
        sample = dict(physical_row_ordinal=i, time_ms=row["time_ms"], packet_id=row["packet_id"],
                      remaining_s=row["value"])
        if a in self.pending:
            self._flush(a, sample)
        self.timers[a] = sample

    def _state(self, row):
        if (row["group_path"] != CACHE or row["handle"] != 1
                or self.declared.get(CACHE, {}).get(1) != (BEEP, 3522596993)):
            raise WireError("beep_route")
        name, crc = row["field_name"], row["compatible_checksum"]
        if name == BEEP and crc is None and empty_parameters(row):
            return None
        if (name != TICK or crc != TICK_DECL[1] or self.declared.get(PARENT, {}).get(0) != TICK_DECL
                or not valid_window(row["raw_bits"], row["bit_count"], 3) or row["raw_bits"][0] >= 8):
            raise WireError("beep_state")
        code = row["raw_bits"][0]
        check_typed_column(row, "value_i64", "beep_projection", expected=code)
        return code

    def observe(self, i, row):
        a = self._actor(i, row)
        code = self._state(row)
        kind = ("omitted" if code is None else "explicit_zero" if code == 0
                else f"explicit_{code}" if code <= 4 else "unknown_code")
        self.counts["calls"] += 1
        self.counts[kind] += 1
        if a not in self.previous:
            self.counts["bombs"] += 1
            self.counts["initial_explicit"] += code is not None
        record = dict(bomb_net_guid=a, physical_row_ordinal=i, time_ms=row["time_ms"], packet_id=row["packet_id"],
                      state_code=code, omitted=code is None, branch=kind, previous_gap_ms=None,
                      step=None, prior_clock=self.timers.get(a))
        self.records.append(record)
        self.pending[a].append((self.previous.get(a), record))
        self.previous[a] = record

    def _flush(self, actor, after):
        for previous, record in self.pending.pop(actor, ()):
            before, t = record["prior_clock"], record["time_ms"]
            nearest = min((s for s in (before, after) if s), key=lambda s: abs(t - s["time_ms"]), default=None)
            record.update(next_clock=after, nearest_clock=nearest, band_miss=None)
            self.counts["clock_unbracketed"] += before is None or after is None
            if nearest:
                self.counts["nearest_same_ms"] += nearest["time_ms"] == t
                self.counts["nearest_same_packet"] += nearest["packet_id"] == record["packet_id"]
            else:
                self.counts["clock_missing"] += 1
            if previous:
                record["previous_gap_ms"] = t - previous["time_ms"]
                self.counts["intervals"] += 1
                prior = previous["nearest_clock"]
                if nearest and prior:
                    self.counts["nearest_not_decreasing"] += nearest["remaining_s"] >= prior["remaining_s"]
            if record["branch"] in ("unknown_code", "explicit_zero"):
                continue
            state = record["state_code"] or 0
            if previous and previous["branch"] not in ("unknown_code", "explicit_zero"):
                step = record["step"] = state - (previous["state_code"] or 0)
                self.counts["reverse_step"] += step < 0
                self.counts["skipped_step"] += step > 1
            if before:
                band = sum(before["remaining_s"] <= cutoff for cutoff in (20, 10, 5, 0.9))
                record["band_miss"] = band != state
                self.counts["band_miss"] += band != state

    def finish(self):
        for actor in tuple(self.pending):
            self._flush(actor, None)
        return {"beeps": self.records, "beep_counts": dict(self.counts)}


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
        return observed is None and empty_parameters(params[""])
    return set(params) == {"PlantSite"} and observed in (1, 2) and params["PlantSite"] == observed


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
