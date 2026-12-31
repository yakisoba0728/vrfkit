"""Compare shot and damage evidence with independent movement clocks."""
from __future__ import annotations

from bisect import bisect_right
import math

from ..wire import is_u32
from .movement_evidence import BRACKET_MS, Movement


def _forward(pitch, yaw):
    p, y = math.radians(pitch), math.radians(yaw)
    horizontal = math.cos(p)
    return horizontal * math.cos(y), horizontal * math.sin(y), math.sin(p)


def _offset(sample, origin):
    x, y, z = origin
    x, y, z = x - sample["pos_x"], y - sample["pos_y"], z - sample["pos_z"]
    return dict(movement_row_ordinal=sample["physical_row_ordinal"], timestamp=sample["timestamp"],
                time_ms=sample["time_ms"], packet_id=sample["packet_id"], horizontal_cm=math.hypot(x, y), height_cm=z)


def _view(sample, shot, forward):
    if not sample:
        return None
    ax, ay, az = forward
    bx, by, bz = _forward(sample["pitch"], sample["yaw"])
    cross = math.hypot(ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx)
    dot = sum((ax * bx, ay * by, az * bz))
    angle = math.degrees(math.atan2(cross, dot))
    return dict(_offset(sample, shot["position"]), view_error_degrees=angle)


def _queries(shots, hits):
    for shot in shots:
        actor, now = shot["firing"]["character_net_guid"], shot["time_ms"]
        yield actor, now
        yield actor, now + 2000
    for hit in hits:
        yield hit["actor_net_guid"], hit["time_ms"]
        if shooter := hit["parameters"]["EventInstigatorPawn"]:
            yield shooter, hit["time_ms"]


class Motion(Movement):
    FLOATS = (*Movement.FLOATS, "pitch")

    @classmethod
    def for_events(cls, source, shots, points):
        return cls.read(source.root, queries=_queries(shots, points))

    def __init__(self, table):
        import numpy as np

        super().__init__(table)
        times = ((self.data["character_net_guid"].astype(np.uint64) << 32) | self.data["time_ms"])[self.order]
        if np.any(times[:-1] > times[1:]):
            self.positions = np.argsort(times, kind="stable")
            self.times = times[self.positions]
        else:
            self.positions = range(len(times))
            self.times = times

    def control(self, actor, shifted):
        if not is_u32(actor) or not is_u32(shifted):
            return None
        j = bisect_right(self.times, (actor << 32) | shifted) - 1
        if j < 0 or j and self.times[j] == self.times[j - 1]:
            return None
        sample = self._sample(self.positions[j])
        if sample and sample["character_net_guid"] == actor and 0 <= shifted - sample["time_ms"] <= BRACKET_MS:
            return sample
        return None

    def shot(self, shot):
        actor = shot["firing"]["character_net_guid"]
        before, after = self.bracket(actor, shot) or (None, None)
        control = self.control(actor, shot["time_ms"] + 2000)
        forward = _forward(*shot["rotation"][:2]) if before or after or control else None
        return dict(previous=_view(before, shot, forward), next=_view(after, shot, forward),
                    plus_2s=_view(control, shot, forward),
                    replay_minus_start_ms=shot["time_ms"] - 1000 * shot["movement_time"])

    def point(self, hit):
        data = hit["parameters"]
        stamp = data["NetTimestamp"]

        def compare(actor, xyz):
            pair = self.bracket(actor, hit) if actor else None
            if not pair:
                return None
            return {k: dict(_offset(sample, xyz), damage_minus_sample_ticks=128 * stamp - sample["timestamp"]
                            if stamp >= 0 else None) for k, sample in zip(("previous", "next"), pair, strict=True)}

        return dict(shooter=compare(data["EventInstigatorPawn"], data["DamageOrigin"]),
                    target=compare(hit["actor_net_guid"], data["DamageImpactLocation"]))
