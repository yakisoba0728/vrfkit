"""Compare slot-matched casts with decreases under two independent phase origins."""
from __future__ import annotations

from collections import defaultdict

from ability_resources import AMOUNT
from phase_samples import _compare
from resource_history import ORDER, TIME

WINDOW_MS = 32


def _offset(clock, origin, ms):
    stamp = clock and clock[origin]
    return stamp["projected_ms"] - ms if stamp else None


def _near(rows, key, offset=0):
    return [r["cast_index"] for r in rows if r[key] is not None and abs(r[key]-offset) <= WINDOW_MS]


class Spending:
    """Keep all casts in the same body, player, round and slot.

    The time window is a summary of the signed offsets. In particular a
    multi-location cast can contribute several indices to one decrease.
    """
    def __init__(self, casts, elapsed):
        self.elapsed = elapsed
        self.by_slot = defaultdict(list)
        for cast in casts:
            values = cast["values"]
            key = (cast["source_character_net_guid"], cast["source_player_state_net_guid"],
                   values["round"], values["slot"])
            self.by_slot[key].append(cast)

    def compare(self, row, link):
        if (row["status"] != "decoded" or row["field_name"] != AMOUNT
                or row["difference"] is None or row["difference"] >= 0):
            return None
        body, slot, number = link["body"], link["inventory"], link["round"]
        eligible = bool(body and slot and number is not None)
        items = []
        if eligible:
            key = body["character_net_guid"], body["player_state_net_guid"], number, slot["slot"]
            ms = TIME(row)
            for cast in self.by_slot.get(key, ()):
                clock = cast["clock"]
                items.append(dict(cast_index=cast["cast_index"], observation_lag_ms=cast["first_seen_ms"]-ms,
                                  reported_delta_ms=_offset(clock, "reported_phase", ms),
                                  buy_end_delta_ms=_offset(clock, "buy_end", ms),
                                  game_elapsed=_compare(self.elapsed, ms, cast["values"]["cast_time"])))
        return dict(resource_row_ordinal=ORDER(row), decrease=-row["difference"], eligible=eligible,
                    observations=items, reported_phase=_near(items, "reported_delta_ms"),
                    buy_end=_near(items, "buy_end_delta_ms"),
                    shifted_reported_phase=_near(items, "reported_delta_ms", 2000),
                    shifted_buy_end=_near(items, "buy_end_delta_ms", 2000))
