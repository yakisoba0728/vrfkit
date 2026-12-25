"""Measure motion around a force RPC without using its label as a motion detector."""
from __future__ import annotations

from bisect import bisect_left
import math

import numpy as np

from movement_evidence import Movement


def _direction(previous, source, delta):
    x = previous["pos_x"] - source[0]
    y = previous["pos_y"] - source[1]
    distance = math.hypot(x, y)
    speed = math.hypot(*delta[:2])
    if not distance or not speed or not math.isfinite(distance):
        return None
    return (x / distance) * (delta[0] / speed) + (y / distance) * (delta[1] / speed)


class ForceMotion(Movement):
    """The movement clock belongs to one actor and can restart between lives."""

    def __init__(self, table):
        super().__init__(table)
        # Each edge ends at i+1 in packet order. Only use unique packet IDs,
        # consecutive clock ticks and increasing source ordinals.
        def ordered(column):
            return self.data[column][self.order]

        t = ordered("time_ms")
        a = ordered("character_net_guid")
        self.stamps = ordered("timestamp")
        duplicate = self.keys[1:] == self.keys[:-1]
        valid = (self.order[1:] > self.order[:-1]) & (a[1:] == a[:-1]) & ~duplicate
        # Unsigned differences wrap at a clock reset. Check order independently.
        valid &= (self.stamps[1:] > self.stamps[:-1]) & (np.diff(self.stamps) == 1)
        valid &= (t[1:] >= t[:-1]) & (np.diff(t) <= 25)
        valid[1:] &= ~duplicate[:-1]
        valid[:-1] &= ~duplicate[1:]
        finite = np.ones(len(t), dtype=bool)
        for column in self.FLOATS:
            finite &= np.isfinite(self.data[column])
        finite = finite[self.order]
        valid &= finite[:-1] & finite[1:]
        vz = ordered("vel_z")
        self.edges = valid
        self.landings = np.flatnonzero(valid & (vz[:-1] < -100) & (np.abs(vz[1:]) < 10)) + 1

    def _landing(self, i, previous, time):
        j = bisect_left(self.landings, i)
        if not j:
            return None
        end = int(self.landings[j - 1])
        # Even when two endpoints agree, a clock reset or an absent middle
        # packet can invalidate the measured separation.
        if i - end > 72 or not self.edges[end:i - 1].all():
            return None
        low, high = self._sample(end - 1), self._sample(end)
        if (not low or not high or previous["character_net_guid"] != high["character_net_guid"]
                or not 0 <= time - high["time_ms"] <= 550
                or not 0 <= previous["timestamp"] - high["timestamp"] <= 71):
            return None
        return {"descending": low, "grounded": high, "ticks_to_previous": previous["timestamp"] - high["timestamp"]}

    def _crossing(self, i, previous, time, event):
        # The measured delayed impulses carry a fractional tick. Find the
        # unique adjacent pair crossing it, without selecting by velocity.
        target = math.ceil(128 * event["net_timestamp"])
        if not previous["timestamp"] < target <= previous["timestamp"] + 32:
            return None
        positions = np.flatnonzero(self.stamps[i:i + 32] == target) + i
        candidates = []
        for j in positions:
            if not self.edges[i - 1:j].all():
                continue
            before, after = self._sample(j - 1), self._sample(j)
            if (before and after and previous["character_net_guid"] == after["character_net_guid"]
                    and 0 <= after["time_ms"] - time <= 250):
                candidates.append((before, after))
        if len(candidates) != 1:
            return None
        (before, after), = candidates
        change = [after["vel_" + axis] - before["vel_" + axis] for axis in "xyz"]
        return {"before": before, "after": after, "velocity_change": change,
                "velocity_change_cm_s": math.hypot(*change),
                "source_xy_cosine": _direction(previous, event["source_location"], change)}

    def observation(self, row, event):
        actor = row["actor_net_guid"]
        pair = self.bracket(actor, row)
        if not pair:
            return None
        lo, hi = pair
        i = bisect_left(self.keys, (actor << 32) | row["packet_id"])
        time = row["time_ms"]
        result = {"previous": lo, "next": hi, "same_time_as_previous": lo["time_ms"] == time}
        if event["kind"] == "remove":
            earlier = self._sample(i - 2) if i >= 2 and self.edges[i - 2] else None
            result["landing"] = self._landing(i, lo, time)
            result["launch_at_previous"] = (abs(earlier["vel_z"]) < 10 and lo["vel_z"] > 250
                                            if earlier else None)
            result["earlier"] = earlier
        elif event["kind"] == "apply":
            ticks = event["net_timestamp"] * 128
            result["stamp_minus_previous_ticks"] = ticks - lo["timestamp"]
            result["stamp_minus_next_ticks"] = ticks - hi["timestamp"]
            result["clock_crossing"] = self._crossing(i, lo, time, event) if event["module_type"] == 2 else None
        return result
