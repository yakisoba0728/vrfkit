"""Physical actor rows by population and movement rows from the main stream."""
from __future__ import annotations

from bisect import bisect_left
import math

import numpy as np
import pyarrow as pa
import pyarrow.compute as pc

from domain_lifetimes import Dormancy
from wire_bits import InputError, column_records, iter_selected, movement_key, read_parquet


class Actors:
    """Locate one unambiguous lifetime in a single population.

    Open and close packet IDs disambiguate events with the same millisecond.
    Never infer an actor from a channel number or a later open. A wake-up after
    dormancy continues the lifetime (domain_lifetimes): `opens` keeps the first
    open, and `at` returns it with the channel in force at the queried row.
    """

    def __init__(self, rows=(), *, include_static=False):
        self.opens, self.closes = {}, {}
        self.conflicts = set()
        self._include_static = include_static
        self._dormancy = Dormancy()
        self.wake_ordinals = set()
        self._woken = {}  # actor -> [(packet_id, time_ms, open record on the new channel)]
        for i, row in enumerate(rows):
            self.add(i, row)

    def add(self, ordinal, row):
        """Ingest a row using its position before filtering or partitioning."""
        actor, event = row["actor_net_guid"], row["event"]
        if not actor or (actor & 1 and not self._include_static) or event not in ("open", "close", "dormant"):
            return
        woke = self._dormancy.continues(actor, event)
        if event == "dormant":
            return
        if woke and row["class_path"] == self.opens[actor]["class_path"]:
            self.wake_ordinals.add(ordinal)
            view = {**self.opens[actor], "channel_index": row["channel_index"]}
            self._woken.setdefault(actor, []).append((row["packet_id"], row["time_ms"], view))
            return
        index = self.opens if event == "open" else self.closes
        if actor in index:
            self.conflicts.add(actor)
        index[actor] = {**row, "physical_row_ordinal": ordinal}

    @classmethod
    def read(cls, export, *, include_static=False):
        columns = ["actor_net_guid", "class_path", "time_ms", "packet_id", "channel_index", "event"]
        table = read_parquet(export / "actors.parquet", columns=columns)
        return cls(column_records(table, columns), include_static=include_static)

    @property
    def wakes(self):
        """Wake-up opens that continued a lifetime."""
        return len(self.wake_ordinals)

    def woken(self, actor):
        return actor in self._woken

    def last_channel(self, actor):
        """The channel of the actor's latest wake-up, or of its open."""
        views = self._woken.get(actor)
        return views[-1][2]["channel_index"] if views else self.opens[actor]["channel_index"]

    def at(self, actor, row):
        found = self.opens.get(actor)
        if (not found or actor in self.conflicts or (not actor & 1 and not found["class_path"])
                or found["packet_id"] > row["packet_id"] or found["time_ms"] > row["time_ms"]):
            return None
        end = self.closes.get(actor)
        last = found
        views = self._woken.get(actor)
        if views:
            last = views[-1][2]
            found = next((view for packet, time, view in reversed(views)
                          if packet <= row["packet_id"] and time <= row["time_ms"]), found)
        if end and (end["packet_id"] < row["packet_id"] or end["time_ms"] < row["time_ms"]
                    or end["channel_index"] != last["channel_index"]):
            return None
        return found


def checkpoint_registries(export, scopes, *, include_static=False):
    """Load selected snapshots, retaining global actor row ordinals."""
    guids = {i: {} for i in scopes}
    if not guids:
        return {}, {}
    if None in guids:
        raise InputError("null checkpoint_index in requested snapshots")
    wanted = pa.array(sorted(guids))

    def mask(batch):
        return pc.is_in(batch.column("checkpoint_index"), wanted)

    def selected(name, columns, *, as_tuple=False):
        return iter_selected(export / ("checkpoint_" + name + ".parquet"), ["checkpoint_index", *columns],
                             mask, probe_columns=["checkpoint_index"], as_tuple=as_tuple)

    for _, (index, guid, path, outer) in selected("net_guids", ["net_guid", "path", "outer_net_guid"],
                                                 as_tuple=True):
        registry = guids[index]
        if guid in registry:
            raise ValueError("Checkpoint NetGUID repeated in one registry")
        registry[guid] = path, outer
    actors = {i: Actors(include_static=include_static) for i in guids}
    cols = ["actor_net_guid", "class_path", "time_ms", "packet_id", "channel_index", "event"]
    for ordinal, row in selected("actors", cols):
        actors[row["checkpoint_index"]].add(ordinal, row)
    return guids, actors


def sorted_index(keys):
    """Group rows stably and keep only the width needed for physical indices."""
    order = np.argsort(keys, kind="stable")
    # A permutation of n rows only needs to represent indices through n - 1.
    if len(order) <= 1 << 31:
        order = order.astype(np.int32, copy=False)
    return order, keys[order]


class Movement:
    """Read the character's adjacent packets, preserving physical ordinals.

    Timestamp is the movement clock. The packet time is a different clock
    and matching only the nearest millisecond can pick the wrong sample.
    """

    INTS = ("character_net_guid", "packet_id", "time_ms", "timestamp")
    FLOATS = ("pos_x", "pos_y", "pos_z", "vel_x", "vel_y", "vel_z", "yaw")

    def __init__(self, table):
        self.data = {k: movement_key(table, k).to_numpy() for k in self.INTS}
        self.data.update((k, table[k].to_numpy()) for k in self.FLOATS)
        self.order, self.keys = sorted_index(self._actor_keys("packet_id"))

    def _actor_keys(self, column):
        """Pack two validated u32s in a single new buffer, leaving Arrow views intact."""
        keys = self.data["character_net_guid"].astype(np.uint64)
        keys <<= 32
        keys |= self.data[column]
        return keys

    @classmethod
    def read(cls, export):
        return cls(read_parquet(export / "movement.parquet", columns=list(cls.INTS + cls.FLOATS)))

    def _sample(self, index):
        i = int(self.order[index])
        if not all(math.isfinite(self.data[k][i]) for k in self.FLOATS):
            return None
        return {"physical_row_ordinal": i, **{k: column[i].item() for k, column in self.data.items()}}

    def bracket(self, actor, row):
        key = (actor << 32) | row["packet_id"]
        i = bisect_left(self.keys, key)
        if (not i or i == len(self.keys) or self.keys[i] == key
                or (i >= 2 and self.keys[i - 2] == self.keys[i - 1])
                or (i + 1 < len(self.keys) and self.keys[i] == self.keys[i + 1])):
            return None
        before, after = self._sample(i - 1), self._sample(i)
        if (not before or not after or before["character_net_guid"] != actor or after["character_net_guid"] != actor
                or before["physical_row_ordinal"] >= after["physical_row_ordinal"]
                or after["timestamp"] != before["timestamp"] + 1
                or not before["time_ms"] <= row["time_ms"] <= after["time_ms"]
                or after["time_ms"] - before["time_ms"] > 25):
            return None
        return before, after

    def effect(self, event, row):
        pair = self.bracket(event["actor_net_guid"], row)
        if not pair:
            return None
        before, after = pair
        x, y, _ = event["position"]
        return {"previous": before, "next": after,
                "previous_xy_distance_cm": math.hypot(x - before["pos_x"], y - before["pos_y"]),
                "yaw_matches_next": abs((event["yaw_degrees"] - after["yaw"] + 180) % 360 - 180) < .00002,
                "upward_transition": abs(before["vel_z"]) < 10 and after["vel_z"] > 250,
                "landing_transition": before["vel_z"] < -100 and abs(after["vel_z"]) < 10}
