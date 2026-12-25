"""Compare control writes and effect clocks with per-actor movement tracks."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
import math

import numpy as np
import pyarrow.compute as pc
import pyarrow.parquet as pq

from inventory_slots import BUILDS, LEGACY
from movement_controls import PREFIX
from wire_bits import WireError, check_typed_column, read_parquet, uint32_column, valid_window

MODE = "ReplicatedMovementMode"
HELD = "bCrouchHeld"
CHECKSUM = {MODE: 2666583754, HELD: 1111509696}
TICK_MS = 1000 / 128


def field(row, build, declared, actors):
    """Check a separate character or pawn field before comparing it with movement."""
    key = row["field_name"]
    if key not in CHECKSUM or build not in BUILDS:
        raise WireError("movement_write_scope")
    if key == MODE:
        slot, width, column = 27 if build in LEGACY else 30, 8, "value_i64"
    else:
        if build == PREFIX + "12.11":
            raise WireError("movement_write_scope")
        slot = 51 if build.startswith(PREFIX + "11.") else 53 if build in LEGACY else 58
        width, column = 1, "value_bool"
    actor, group = row["actor_net_guid"], row["group_path"]
    owner = actors.at(actor, row)
    if (not owner or actor & 1 or row["object_net_guid"] is not None or group != owner["class_path"]
            or row["channel_index"] != owner["channel_index"]):
        raise WireError("movement_write_actor")
    if (row["handle"] != slot or row["compatible_checksum"] != CHECKSUM[key]
            or declared.get(group, {}).get(slot) != (key, CHECKSUM[key])):
        raise WireError("movement_write_declaration")
    raw = row["raw_bits"]
    if not valid_window(raw, row["bit_count"], width) or raw[0] >= 1 << width:
        raise WireError("movement_write_width")
    if key == MODE and raw[0] not in (0, 1, 3, 5):
        raise WireError("movement_write_mode")
    check_typed_column(row, column, "movement_write_overlay", expected=raw[0])
    return bool(raw[0]) if key == HELD else raw[0]


COORDINATES = ("character_net_guid", "time_ms", "packet_id", "timestamp")
TRACK = (*COORDINATES, "rotation_yaw_multiplier", "unused_byte", "optional_byte", "variant1_flag", "movement_mode")
XYZ = ("pos_x", "pos_y", "pos_z")
VELOCITY = ("vel_x", "vel_y", "vel_z")
_BATCH_ROWS = 65536


def _arrays(batch, names):
    columns = {k: batch.column(k) for k in names}
    if names == TRACK:
        # Check the range without changing the original dtype or nullable promotion.
        for k in COORDINATES:
            uint32_column(columns[k], k, "movement_inputs")
        columns["valid"] = pc.is_valid(columns.pop("movement_mode"))
        columns["posture"] = pc.fill_null(pc.cast(columns.pop("optional_byte"), "int16"), -1)
        columns["marker"] = pc.fill_null(pc.cast(columns.pop("variant1_flag"), "int8"), -1)
    return {k: v.to_numpy(zero_copy_only=False) for k, v in columns.items()}


def _read_columns(path, names):
    """Keep the track in NumPy without retaining both full Arrow tables."""
    with pq.ParquetFile(path, pre_buffer=False) as source:
        size = source.metadata.num_rows
        if not set(names).issubset(source.schema_arrow.names):
            # ParquetFile silently omits missing columns. Preserve read_table's error.
            return _arrays(read_parquet(path, columns=list(names)), names)
        if size <= _BATCH_ROWS:
            return _arrays(source.read(columns=list(names), use_threads=False), names)
        out = {}
        # Mirror Arrow's read-only views and its writable copies for nullable columns.
        writable = set()
        start = 0
        for batch in source.iter_batches(batch_size=_BATCH_ROWS, columns=list(names), use_threads=False):
            end = start + batch.num_rows
            for key, values in _arrays(batch, names).items():
                if values.flags.writeable:
                    writable.add(key)
                if not start:
                    out[key] = np.empty(size, dtype=values.dtype)
                elif out[key].dtype != values.dtype:
                    # Arrow promotes an integer column when its first null appears.
                    dtype = np.promote_types(out[key].dtype, values.dtype)
                    if dtype != out[key].dtype:
                        wider = np.empty(size, dtype=dtype)
                        wider[:start] = out[key][:start]
                        out[key] = wider
                out[key][start:end] = values
            start = end
        if start != size:
            raise WireError("movement_timeline_length")
        for key in out.keys() - writable:
            out[key].flags.writeable = False
        return out


def _search(values, target, lo, hi, *, right=False):
    # np.searchsorted can promote the entire uint32 track to match a
    # Python int or fractional time. Bisect only compares log(n) values.
    # Keep NumPy's ordering of NaN after all integer keys.
    if target != target:
        return hi
    return (bisect_right if right else bisect_left)(values, target, lo, hi)


class Timeline:
    """Index by actor and physical row. The movement tick resets between rounds."""

    @classmethod
    def read(cls, companion, export):
        columns = _read_columns(companion, TRACK)
        movement = _read_columns(export / "movement.parquet", XYZ + VELOCITY)
        if len(columns["time_ms"]) != len(movement["pos_x"]):
            raise WireError("movement_timeline_length")
        return cls({**columns, **movement})

    def __init__(self, columns):
        self.data = columns
        actor = columns["character_net_guid"]
        self.order = np.argsort(actor, kind="stable")
        ids = actor[self.order]
        self.times = columns["time_ms"][self.order]
        self.packets = columns["packet_id"][self.order]
        # Native integer buffers expose Python ints without NumPy scalar
        # promotion. Non-native arrays require NumPy's byte-order handling.
        self._times = self.times.data if self.times.dtype.isnative else self.times
        self._packets = self.packets.data if self.packets.dtype.isnative else self.packets
        if np.any((ids[1:] == ids[:-1]) & ((self.times[1:] < self.times[:-1])
                                          | (self.packets[1:] < self.packets[:-1]))):
            raise WireError("movement_track_order")
        cuts = np.flatnonzero(ids[1:] != ids[:-1]) + 1
        self.bounds = {int(ids[i]): (int(i), int(j)) for i, j in zip(np.r_[0, cuts], np.r_[cuts, len(ids)])
                       if i < j}

    def sample(self, k, *, motion=False):
        i = int(self.order[k])
        d = self.data
        value = dict(movement_row_ordinal=i, time_ms=int(d["time_ms"][i]), packet_id=int(d["packet_id"][i]),
                     timestamp=int(d["timestamp"][i]), valid=bool(d["valid"][i]),
                     mode_word=int(d["unused_byte"][i]), held_bit=bool(d["rotation_yaw_multiplier"][i] & 2),
                     optional_byte=int(d["posture"][i]) if d["posture"][i] >= 0 else None,
                     variant1_flag=bool(d["marker"][i]) if d["marker"][i] >= 0 else None)
        if motion:
            value.update(position_cm=[float(d[n][i]) for n in XYZ], velocity_cm_s=[float(d[n][i]) for n in VELOCITY])
        return value

    def bracket(self, row, value):
        """Keep both witnesses. Never infer packet order for co-packet rows."""
        lo, hi = self.bounds.get(row["actor_net_guid"], (0, 0))
        p, t = row["packet_id"], row["time_ms"]
        k = _search(self._packets, p, lo, hi)
        before = self.sample(k - 1) if k > lo else None
        after = self.sample(k) if k < hi else None
        status = "unbracketed"
        if before and after:
            if after["packet_id"] == p:
                status = "same_packet"
            elif (before["timestamp"] + 1 != after["timestamp"]
                  or not before["time_ms"] <= t <= after["time_ms"]
                  or after["time_ms"] - before["time_ms"] > 25):
                status = "gap"
            elif not (before["valid"] and after["valid"]):
                status = "invalid_sample"
            else:
                key = "held_bit" if row["field_name"] == HELD else "mode_word"
                status = ("disagrees" if after[key] != value else
                          "already_set" if before[key] == value else "edge")
        return dict(previous=before, next=after, comparison=status)

    def motion(self, k):
        current = self.sample(k, motion=True)
        a = int(self.data["character_net_guid"][self.order[k]])
        previous = self.sample(k - 1, motion=True) if k > self.bounds[a][0] else None
        delta = distance = None
        if (previous and previous["timestamp"] + 1 == current["timestamp"]
                and previous["valid"] and current["valid"]):
            distance = math.dist(current["position_cm"], previous["position_cm"])
            if current["optional_byte"] is not None:
                # For this difference only, use zero at an omitted start.
                # Both original optional values remain visible to the caller.
                delta = current["optional_byte"] - (previous["optional_byte"] or 0)
        return dict(previous=previous, current=current, displacement_cm=distance, posture_step=delta)

    def markers(self):
        """Yield every transmitted set bit even when there is no usable neighbor."""
        for k in np.flatnonzero(self.data["marker"][self.order] == 1):
            yield int(self.data["character_net_guid"][self.order[k]]), self.motion(int(k))

    def align(self, actor, time_ms, tick, offset):
        """An exact tick in a local time window, never a nearest-tick fallback."""
        center = time_ms + offset * TICK_MS
        lo, hi = self.bounds.get(actor, (0, 0))
        left = _search(self._times, center - 100, lo, hi)
        right = _search(self._times, center + 100, lo, hi, right=True)
        ids = self.order[left:right]
        matches = np.flatnonzero(self.data["timestamp"][ids] == tick + offset)
        if len(matches) != 1:
            return dict(status="ambiguous" if len(matches) else "absent", motion=None)
        sample = self.motion(left + int(matches[0]))
        return dict(status="matched" if sample["current"]["valid"] else "invalid_sample", motion=sample)
