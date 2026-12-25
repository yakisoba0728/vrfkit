"""Check reset poses against adjacent movement, including within a millisecond."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
from contextlib import closing
import math

import numpy as np
import pyarrow as pa

from wire_bits import WireError, iter_selected, movement_key, require_u32_keys

BEFORE, AFTER = 110, 480
POINT = ("pos_x", "pos_y", "pos_z")
COLUMNS = ["time_ms", "packet_id", "character_net_guid", "timestamp", "yaw", *POINT]


def _measure(reset, sample):
    if sample is None:
        return None
    t, packet, i, row = sample
    xyz = [row[k] for k in POINT]
    yaw = row["yaw"]
    if not all(v is not None and math.isfinite(v) for v in (*xyz, yaw)):
        raise WireError("life_motion_value")
    tx, ty, tz = reset["translation"]
    expected = reset["yaw_degrees"]

    def angle(a):
        return abs((yaw - a + 180) % 360 - 180)

    return dict(movement_row_ordinal=i, time_ms=t, packet_id=packet, movement_tick=row["timestamp"],
                position=xyz, yaw_degrees=yaw, horizontal_cm=math.hypot(tx-xyz[0], ty-xyz[1]),
                vertical_cm=abs(tz-xyz[2]), yaw_error_degrees=angle(expected),
                opposite_sign_error_degrees=angle(-expected), half_yaw_error_degrees=angle(expected / 2))


class Motion:
    def __init__(self, rows):
        self.by_actor = defaultdict(list)
        for i, row in rows:
            require_u32_keys(i, row, "movement", "packet_id", "timestamp")
            seq = self.by_actor[row["character_net_guid"]]
            t, p = row["time_ms"], row["packet_id"]
            if seq and (seq[-1][0] > t or seq[-1][1] > p or seq[-1][2] >= i):
                raise WireError("life_motion_order")
            seq.append((t, p, i, row))

    @classmethod
    def read(cls, export, resets):
        # Search in compressed (actor, ms) order. Test the actor explicitly
        # at both edges, including around zero and the last u32 millisecond.
        keys = np.array(sorted({(r["target"]["character_net_guid"] << 32) | r["time_ms"] for r in resets}),
                        dtype=np.uint64)
        if not len(keys):
            return cls([])

        def mask(batch):
            who = movement_key(batch, "character_net_guid").to_numpy().astype(np.uint64)
            time = movement_key(batch, "time_ms").to_numpy().astype(np.uint64)
            j = np.searchsorted(keys, (who << 32) | time)
            left = keys[np.maximum(j-1, 0)]
            right = keys[np.minimum(j, len(keys)-1)]
            later = ((left >> 32) == who) & (time <= (left & 0xFFFFFFFF) + AFTER) & (j > 0)
            earlier = ((right >> 32) == who) & ((right & 0xFFFFFFFF) <= time + BEFORE) & (j < len(keys))
            return pa.array(later | earlier)

        with closing(iter_selected(export / "movement.parquet", COLUMNS, mask)) as rows:
            return cls(rows)

    def compare(self, reset):
        seq = self.by_actor.get(reset["target"]["character_net_guid"], ())
        t = reset["time_ms"]
        j = bisect_left(seq, (t, reset["packet_id"]))
        before = seq[j-1] if j and seq[j-1][0] >= t-BEFORE else None
        after = seq[j] if j < len(seq) and seq[j][0] <= t+AFTER else None
        return dict(previous=_measure(reset, before), following=_measure(reset, after))
