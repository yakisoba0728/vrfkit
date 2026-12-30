"""Same-millisecond samples and their immediate neighbors, with no interpolation."""
from __future__ import annotations

import struct
from bisect import bisect_left, bisect_right
from collections import defaultdict
from operator import attrgetter
from typing import NamedTuple

from ..wire import WireError, same_coordinates
from .inventory_slots import BUILDS
from .parameters import scalar, witness
from .player_identity import GAME
from .respawns import typed

ELAPSED = "GamePhaseElapsedTime"
WORLD = "ReplicatedWorldTimeSecondsDouble"
CLOCKS = {ELAPSED: (2292253072, "f"), WORLD: (3201434597, "d")}
_TIME = attrgetter("time_ms")


class _Sample(NamedTuple):
    """The clock join needs only an ordinal and the observed time and value."""
    ordinal: int
    time_ms: int
    value: float | None


def _sample(series, ms, expected):
    left, right = bisect_left(series, ms, key=_TIME), bisect_right(series, ms, key=_TIME)
    match = series[left] if right - left == 1 else None
    actual = match and match.value

    def equal(index):
        if expected is not None and 0 <= index < len(series) and series[index].value is not None:
            return series[index].value == expected
        return None

    different = actual is not None and expected is not None
    return dict(samples=right - left, seconds=actual, row_ordinal=match and match.ordinal,
                equal=actual == expected if different else None, difference=actual - expected if different else None,
                previous_equal=equal(left - 1), next_equal=equal(right))


class Samples:
    def __init__(self, roster):
        self.roster = roster
        self.routes = {(group, h): name for group in GAME for h, (name, _) in roster.declared.get(group, {}).items()
                       if name in CLOCKS}
        self.by_field = defaultdict(list)

    def relevant(self, row):
        return row["field_name"] in CLOCKS or (row["group_path"], row["handle"]) in self.routes

    def observe(self, i, row):
        path, h = row["group_path"], row["handle"]
        name = self.routes.get((path, h))
        try:
            opened = self.roster.actors.on_channel(row)
            if (name is None or self.roster.build not in BUILDS or row["object_net_guid"] is not None or not opened
                    or row["actor_net_guid"] & 1 or opened["class_path"] != path or not same_coordinates(row, row)):
                raise WireError("game_clock_actor")
            crc, fmt = CLOCKS[name]
            if ((name, crc) != (row["field_name"], row["compatible_checksum"])
                    or (name, crc) != self.roster.declared[path][h]):
                raise WireError("game_clock_declaration")
            typed(row, "value_f64")
            value, status = scalar(row, fmt), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        entry = dict(witness(i, row, value), status=status)
        history = self.by_field[row["actor_net_guid"], name or row["field_name"]]
        if history and history[-1].time_ms > entry["time_ms"]:
            raise WireError("game_clock_order")
        history.append(_Sample(i, entry["time_ms"], entry["value"]))
        return entry

    def compare(self, game, ms, elapsed, transform):
        phase = _sample(self.by_field.get((game, ELAPSED), ()), ms, elapsed)
        world = _sample(self.by_field.get((game, WORLD), ()), ms, None)
        seconds, matches = world["seconds"], None
        if seconds is not None and transform is not None:
            try:
                matches = struct.unpack("<f", struct.pack("<f", seconds))[0] == transform
            except OverflowError as exc:
                raise WireError("game_clock_overflow") from exc
        return dict(elapsed=phase, world=dict(samples=world["samples"], row_ordinal=world["row_ordinal"],
                                               seconds=seconds, transform_equal_f32=matches))
