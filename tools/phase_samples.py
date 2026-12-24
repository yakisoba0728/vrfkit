"""Compare observed game clocks at a tick, never interpolate between samples."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
import struct

from combat_reports import _typed
from continuous_values import scalar
from effect_links import witness
from inventory_slots import BUILDS
from team_state import GAME
from wire_bits import WireError

ELAPSED = "GamePhaseElapsedTime"
WORLD = "ReplicatedWorldTimeSecondsDouble"
CLOCKS = {ELAPSED: (2292253072, "<f"), WORLD: (3201434597, "<d")}


def _time(record):
    return record["time_ms"]


def _compare(samples, ms, expected):
    i, j = bisect_left(samples, ms, key=_time), bisect_right(samples, ms, key=_time)
    sample = samples[i] if j == i+1 else None
    actual = sample and sample["value"]
    result = {"samples": j-i, "row_ordinal": sample and sample["physical_row_ordinal"], "seconds": actual,
              "equal": None, "difference": None, "previous_equal": None, "next_equal": None}
    if expected is not None:
        if actual is not None:
            result.update(equal=actual == expected, difference=actual - expected)
        if i and samples[i-1]["value"] is not None:
            result["previous_equal"] = samples[i-1]["value"] == expected
        if j < len(samples) and samples[j]["value"] is not None:
            result["next_equal"] = samples[j]["value"] == expected
    return result


class Samples:
    def __init__(self, roster):
        self.roster = roster
        self.routes = {(g, h): name for g in GAME for h, (name, _) in roster.declared.get(g, {}).items()
                       if name in CLOCKS}
        self.by_field = defaultdict(list)

    def relevant(self, row):
        return row["field_name"] in CLOCKS or (row["group_path"], row["handle"]) in self.routes

    def _read(self, row):
        a, group, h = row["actor_net_guid"], row["group_path"], row["handle"]
        actor = self.roster.actors.at(a, row)
        name = self.routes.get((group, h))
        if (not name or self.roster.build not in BUILDS or not actor or a & 1 or actor["class_path"] != group
                or row["channel_index"] != actor["channel_index"] or row["object_net_guid"] is not None):
            raise WireError("game_clock_actor")
        crc, fmt = CLOCKS[name]
        if (row["field_name"] != name or row["compatible_checksum"] != crc
                or self.roster.declared[group][h] != (name, crc)):
            raise WireError("game_clock_declaration")
        _typed(row, "value_f64")
        return scalar(row, fmt, "value_f64")

    def observe(self, i, row):
        try:
            value, status = self._read(row), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        sample = dict(witness(row, i, value), status=status)
        name = self.routes.get((row["group_path"], row["handle"]), row["field_name"])
        records = self.by_field[row["actor_net_guid"], name]
        if records and _time(records[-1]) > _time(sample):
            raise WireError("game_clock_order")
        records.append(sample)
        return sample

    def compare(self, game, ms, elapsed, transform):
        """A same-tick equality is a cross-check. It never selects a call or a cast."""
        phase = _compare(self.by_field.get((game, ELAPSED), ()), ms, elapsed)
        world = _compare(self.by_field.get((game, WORLD), ()), ms, None)
        world = {k: world[k] for k in ("samples", "row_ordinal", "seconds")}
        observed = world["seconds"]
        equal = None
        if observed is not None and transform is not None:
            try:
                equal = struct.unpack("<f", struct.pack("<f", observed))[0] == transform
            except OverflowError as exc:
                raise WireError("game_clock_overflow") from exc
        return {"elapsed": phase, "world": dict(world, transform_equal_f32=equal)}
