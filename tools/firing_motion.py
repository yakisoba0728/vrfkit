"""Measure firing origins, views and point damage against movement packets.

Keep the demo's millisecond clock separate from character movement ticks.
Both participants can have the very same tick. Equal clocks alone cannot
identify which character a damage invocation concerns.
"""
from __future__ import annotations

from bisect import bisect_right
import math

from export_scan import is_u32
from movement_evidence import Movement, sorted_index


def _forward(pitch, yaw):
    p, y = math.radians(pitch), math.radians(yaw)
    return math.cos(p) * math.cos(y), math.cos(p) * math.sin(y), math.sin(p)


def _angle(u, v):
    cross = [u[j] * v[k] - u[k] * v[j] for j, k in ((1, 2), (2, 0), (0, 1))]
    return math.degrees(math.atan2(math.hypot(*cross), sum(x * y for x, y in zip(u, v))))


def _offset(row, origin):
    if not row:
        return None
    dx, dy, dz = (x - row["pos_" + axis] for axis, x in zip("xyz", origin))
    return {"movement_row_ordinal": row["physical_row_ordinal"], "timestamp": row["timestamp"],
            "time_ms": row["time_ms"], "packet_id": row["packet_id"],
            "horizontal_cm": math.hypot(dx, dy), "height_cm": dz}


def _view(row, play):
    result = _offset(row, play["position"])
    if result:
        result["view_error_degrees"] = _angle(_forward(*play["rotation"][:2]), _forward(row["pitch"], row["yaw"]))
    return result


class Motion(Movement):
    FLOATS = (*Movement.FLOATS, "pitch")

    def __init__(self, table):
        super().__init__(table)
        # Use the inherited sample accessor, whose input is in packet order.
        self.to_packet, self.dates = sorted_index(self._actor_keys("time_ms")[self.order])

    @classmethod
    def for_events(cls, export, shots, points):
        """Index each shooter, target and shifted control with its physical neighbors."""
        def queries():
            for shot in shots:
                actor, time = shot["firing"]["character_net_guid"], shot["time_ms"]
                yield actor, time
                yield actor, time + 2000
            for hit in points:
                yield hit["actor_net_guid"], hit["time_ms"]
                if actor := hit["parameters"]["EventInstigatorPawn"]:
                    yield actor, hit["time_ms"]

        return cls.read(export, queries=queries())

    def control(self, actor, time):
        """Last single sample within the preceding 25 ms of a shifted time."""
        if not is_u32(actor) or not is_u32(time):
            return None
        i = bisect_right(self.dates, (actor << 32) | time) - 1
        if i < 0 or (i and self.dates[i] == self.dates[i - 1]):
            return None
        sample = self._sample(self.to_packet[i])
        if sample and sample["character_net_guid"] == actor and 0 <= time - sample["time_ms"] <= 25:
            return sample
        return None

    def shot(self, play):
        actor = play["firing"]["character_net_guid"]
        before, after = self.bracket(actor, play) or (None, None)
        shifted = self.control(actor, play["time_ms"] + 2000)
        return {"previous": _view(before, play), "next": _view(after, play), "plus_2s": _view(shifted, play),
                "replay_minus_start_ms": play["time_ms"] - 1000 * play["movement_time"]}

    def point(self, hit):
        data, actor = hit["parameters"], hit["actor_net_guid"]
        stamp = data["NetTimestamp"]

        def sample(row, position):
            metrics = _offset(row, position)
            if metrics:
                metrics["damage_minus_sample_ticks"] = 128 * stamp - row["timestamp"] if stamp >= 0 else None
            return metrics

        def compare(who, location):
            pair = self.bracket(who, hit) if who else None
            if not pair:
                return None
            return {"previous": sample(pair[0], location), "next": sample(pair[1], location)}

        return {"shooter": compare(data["EventInstigatorPawn"], data["DamageOrigin"]),
                "target": compare(actor, data["DamageImpactLocation"])}
