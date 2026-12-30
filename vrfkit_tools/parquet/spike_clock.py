"""Countdown measurements, beep brackets and unique terminal event corroboration."""
from __future__ import annotations

import math
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass
from operator import itemgetter

from ..wire import WireError, check_typed_column, same_coordinates, valid_window
from .movement_evidence import Actors, lifetime_index
from .replication_schema import main_declarations
from .spike_events import BOMB, DONE, EXPLODE, PLANT, empty_parameters

TIMER = "TimeRemainingToExplode"
INITIAL = "BombInitializeComplete"
BEEP, TICK = "MulticastBeep", "MulticastBeep.BombTickState"
CACHE = BOMB + "_ClassNetCache"
PARENT = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:" + BEEP
STATE = ("BombTickState", 1266963872)
POSITION = itemgetter("time_ms", "packet_id", "order")
COUNT_KEYS = ("clock samples", "unreadable clock samples", "clock ties", "clock increases",
              "plants without a clock", "plants without an initialization write", "plants with a positive last clock",
              "plants with no confirmed terminal call", "plants with a confirmed explosion", "plants with a confirmed defuse",
              "explosion calls without a matching plant", "explosion clock errors above 16 ms")
BEEP_KEYS = ("calls bombs omitted explicit_zero explicit_1 explicit_2 explicit_3 explicit_4 unknown_code initial_explicit "
             "reverse_step skipped_step intervals clock_unbracketed clock_missing nearest_same_ms nearest_same_packet "
             "nearest_not_decreasing band_miss").split()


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
        value = row["value"]
        if row["field_name"] == INITIAL:
            self.initialization_writes += 1
            self.initialized = value if valid_window(row["raw_bits"], row["bit_count"], 1) else None
            return
        self.samples += 1
        if value is None or not valid_window(row["raw_bits"], row["bit_count"], 64):
            self.unreadable += 1
            self.last_ms = self.last_s = None
            return
        if self.samples == 1:
            self.first_ms, self.first_s = row["time_ms"], value
        if self.last_s is not None:
            self.ties += value == self.last_s
            self.increases += value > self.last_s
        self.minimum_s = min(self.minimum_s, value) if self.minimum_s is not None else value
        self.last_ms, self.last_s = row["time_ms"], value

    def summary(self, counts):
        counts["clock samples"] += self.samples
        counts["unreadable clock samples"] += self.unreadable
        counts["clock ties"] += self.ties
        counts["clock increases"] += self.increases
        counts["plants without a clock"] += self.samples == self.unreadable
        counts["plants without an initialization write"] += not self.initialization_writes
        counts["plants with a positive last clock"] += self.last_s is not None and self.last_s > 0
        return dict(asdict(self), terminal=None, terminal_ms=None, delay_after_last_sample_ms=None,
                    explosion_clock_error_ms=None)


def _code(row, declared):
    if row["group_path"] != CACHE or row["handle"] != 1 or declared.get(CACHE, {}).get(1) != (BEEP, 3522596993):
        raise WireError("beep_route")
    name, crc = row["field_name"], row["compatible_checksum"]
    if name == BEEP and crc is None and empty_parameters(row):
        return None
    if (name != TICK or crc != STATE[1] or declared.get(PARENT, {}).get(0) != STATE
            or not valid_window(row["raw_bits"], row["bit_count"], 3) or row["raw_bits"][0] > 7):
        raise WireError("beep_state")
    code = row["raw_bits"][0]
    check_typed_column(row, "value_i64", "beep_projection", expected=code)
    return code


class Beeps:
    def __init__(self, source, *, roster=None):
        self.declared = roster.declared if roster else main_declarations(source.info, paths=(BOMB, CACHE, PARENT))
        self.actors = roster.actors if roster else Actors.read(source)
        self.records, self.last, self.previous, self.timers = [], {}, {}, {}
        self.pending = defaultdict(list)
        self.counts = Counter(dict.fromkeys(BEEP_KEYS, 0))

    def _position(self, i, row):
        actor = row["actor_net_guid"]
        opening = self.actors.on_channel(row)
        if (not opening or opening["class_path"] != BOMB or actor & 1
                or row["object_net_guid"] is not None or not same_coordinates(row, row)):
            raise WireError("beep_owner")
        ms, packet = row["time_ms"], row["packet_id"]
        if actor in self.last:
            j, t, p = self.last[actor]
            if i <= j or ms < t or packet < p:
                raise WireError("beep_order")
        self.last[actor] = i, ms, packet
        return actor, dict(physical_row_ordinal=i, time_ms=ms, packet_id=packet)

    def clock(self, i, row):
        actor, point = self._position(i, row)
        declaration = TIMER, 513457490
        if (row["group_path"] != BOMB or row["handle"] != 15 or self.declared.get(BOMB, {}).get(15) != declaration
                or (row["field_name"], row["compatible_checksum"]) != declaration or row["value"] is None
                or not valid_window(row["raw_bits"], row["bit_count"], 64)):
            raise WireError("beep_clock")
        point["remaining_s"] = row["value"]
        self._flush(actor, point)
        self.timers[actor] = point

    def observe(self, i, row):
        actor, point = self._position(i, row)
        code = _code(row, self.declared)
        branch = {None: "omitted", 0: "explicit_zero"}.get(code)
        if branch is None:
            branch = f"explicit_{code}" if code <= 4 else "unknown_code"
        if actor not in self.previous:
            self.counts["bombs"] += 1
            self.counts["initial_explicit"] += code is not None
        self.counts[branch] += 1
        self.counts["calls"] += 1
        point.update(bomb_net_guid=actor, state_code=code, omitted=code is None, branch=branch,
                     previous_gap_ms=None, step=None, prior_clock=self.timers.get(actor))
        self.records.append(point)
        self.pending[actor].append((self.previous.get(actor), point))
        self.previous[actor] = point

    def _flush(self, actor, next_sample):
        counts = self.counts
        excluded = {"unknown_code", "explicit_zero"}
        for prior, point in self.pending.pop(actor, ()):
            old, ms = point["prior_clock"], point["time_ms"]
            choices = [row for row in (old, next_sample) if row]
            nearest = min(choices, key=lambda row: abs(row["time_ms"] - ms), default=None)
            point.update(nearest_clock=nearest, next_clock=next_sample, band_miss=None)
            counts["clock_unbracketed"] += len(choices) < 2
            counts["clock_missing"] += not choices
            if nearest:
                counts["nearest_same_ms"] += ms == nearest["time_ms"]
                counts["nearest_same_packet"] += point["packet_id"] == nearest["packet_id"]
            if prior:
                counts["intervals"] += 1
                point["previous_gap_ms"] = ms - prior["time_ms"]
                earlier = prior["nearest_clock"]
                if earlier and nearest:
                    counts["nearest_not_decreasing"] += nearest["remaining_s"] >= earlier["remaining_s"]
            if point["branch"] in excluded:
                continue
            state = point["state_code"] or 0
            if prior and prior["branch"] not in excluded:
                step = point["step"] = state - (prior["state_code"] or 0)
                counts["skipped_step"] += step > 1
                counts["reverse_step"] += step < 0
            if old:
                band = sum(old["remaining_s"] <= limit for limit in (20, 10, 5, .9))
                point["band_miss"] = band != state
                counts["band_miss"] += point["band_miss"]

    def finish(self):
        for actor in list(self.pending):
            self._flush(actor, None)
        return dict(beeps=self.records, beep_counts=dict(self.counts))


def _same_site(call, plant):
    if plant["site_source"] not in {"rpc", "both", "property", "omitted"}:
        return False
    params = call["params"]
    observed = plant["observed_site_index"]
    if observed is None:
        return params.keys() == {""} and empty_parameters(params[""])
    return observed in (1, 2) and params == {"PlantSite": observed}


def _candidates(plant, bomb, history, index, lookup):
    start, = lookup[PLANT, plant["end_time_ms"]]
    scope = start["key"][:2]
    options = []
    if index < len(history) and history[index][1] == "close":
        close_ms = history[index][0][0]
        options.extend(c for c in lookup[EXPLODE, close_ms] if _same_site(c, plant))
    if bomb and bomb.completed:
        _, completed = bomb.completed
        guid = completed["defuser_net_guid"]
        if completed["bomb_has_been_defused"] and guid:
            options.extend(c for c in lookup[DONE, completed["end_time_ms"]] if c["params"] == {"DefusingCharacter": guid})
    return [c for c in options if all(scope) and c["key"][:2] == scope
            and POSITION(c) > POSITION(start) and lifetime_index(history, POSITION(c)) == index]


def attach(plants, calls, bombs, events, counts):
    """Keep the closing time distinct from proof of an explosion."""
    lookup, claims, candidates = defaultdict(list), Counter(), {}
    for call in calls:
        lookup[call["rpc"], call["time_ms"]].append(call)
    for i, plant in enumerate(plants):
        plant["clock"] = None
        key = plant.pop("_lifetime", None)
        if key is None:
            continue
        actor, index = key
        bomb = bombs.get(key)
        plant["clock"] = (bomb.clock if bomb else Clock()).summary(counts)
        found = _candidates(plant, bomb, events[actor], index, lookup)
        claims.update(c["order"] for c in found)
        if len(found) == 1:
            candidates[i] = found[0]
    for i, plant in enumerate(plants):
        if plant["outcome"] != "planted":
            continue
        call = candidates.get(i)
        if not call or claims[call["order"]] != 1:
            counts["plants with no confirmed terminal call"] += 1
            continue
        clock = plant["clock"]
        exploded = call["rpc"] == EXPLODE
        kind = "explosion" if exploded else "defuse"
        counts["plants with a confirmed " + kind] += 1
        clock.update(terminal="exploded" if exploded else "defused", terminal_ms=call["time_ms"])
        if clock["last_ms"] is not None:
            elapsed = clock["delay_after_last_sample_ms"] = call["time_ms"] - clock["last_ms"]
            if exploded:
                error = elapsed - 1000 * clock["last_s"]
                if math.isfinite(error):
                    clock["explosion_clock_error_ms"] = error
                counts["explosion clock errors above 16 ms"] += abs(error) > 16
    counts["explosion calls without a matching plant"] = sum(c["rpc"] == EXPLODE for c in calls) - counts[
        "plants with a confirmed explosion"]
