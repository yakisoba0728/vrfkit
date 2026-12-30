"""Actor lifetimes and samples bounded by packet, time and physical row."""
from __future__ import annotations

import math
from bisect import bisect_left
from collections import defaultdict
from typing import NamedTuple
from pathlib import Path

from ..wire import ACTOR_COORDINATES, InputError, is_u32, require_u32_keys
from .reader import Export, match_labels, projected_file, u32_column
from .replication_schema import snapshot_index

ACTORS = (*ACTOR_COORDINATES, "event", "class_path")
BOUNDARIES = ("open", "dormant", "close")
BRACKET_MS = 25
LAST = float("inf")


class Position(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    channel: int
    actor: int
    component: int | None = None

    @classmethod
    def read(cls, ordinal, row):
        return cls(ordinal, row["time_ms"], row["packet_id"], row["channel_index"],
                   row["actor_net_guid"], row.get("object_net_guid"))

    def clock(self) -> dict[str, int]:
        return dict(time_ms=self.time_ms, packet_id=self.packet_id)

    def follows(self, other: Position) -> bool:
        return self.row >= other.row and self.time_ms >= other.time_ms and self.packet_id >= other.packet_id


class Lifetime(NamedTuple):
    actor: int
    opening: int
    path: str
    start_ms: int
    packet_id: int
    channel: int
    closing: int | None
    end_ms: int | None
    end_packet: int | None

    @classmethod
    def read(cls, actors, actor):
        start, stop = actors.opens[actor], actors.closes.get(actor, {})
        return cls(actor, start["physical_row_ordinal"], start["class_path"], start["time_ms"],
                   start["packet_id"], start["channel_index"], stop.get("physical_row_ordinal"),
                   stop.get("time_ms"), stop.get("packet_id"))

    def includes(self, point: Position) -> bool:
        return (self.start_ms <= point.time_ms and self.packet_id <= point.packet_id
                and (self.end_ms is None or (self.end_packet is not None and self.end_ms >= point.time_ms
                                              and self.end_packet >= point.packet_id)))


def boundaries(source: Export, *extra, channels=None):
    """Yield chronological actor boundaries. Waking can move an actor to a new channel."""
    by_actor = defaultdict(list)
    for ordinal, row in source.records("actors", (*ACTORS, *extra), text=("event", "class_path"),
                                       required=("actor_net_guid", "time_ms", "event", "class_path", *extra),
                                       select=match_labels("event", BOUNDARIES)):
        require_u32_keys(ordinal, row, "actors", "actor_net_guid", "time_ms")
        for key in ("channel_index", "packet_id"):
            if row.get(key) is not None:
                require_u32_keys(ordinal, row, "actors", key)
        by_actor[row["actor_net_guid"]].append(row)
    for actor, changes in by_actor.items():
        active = last = None
        sleeping = False
        for row in sorted(changes, key=lambda r: (r["time_ms"], -1 if r.get("packet_id") is None else r["packet_id"])):
            t, packet, event = row["time_ms"], row.get("packet_id"), row["event"]
            if packet is not None:
                if last and t != last[0] and packet <= last[1]:
                    raise InputError("inconsistent actor time and packet order")
                last = t, packet
            path, channel = row["class_path"], row.get("channel_index")
            wake = sleeping and event == "open"
            if active and (wake or event != "open"):
                if (path and active[0] and active[0] != path) or (not wake and active[1] != channel):
                    raise InputError("inconsistent actor class or channel")
            if event == "open":
                active = (active[0] if wake else path, channel)
                sleeping = False
            elif event == "dormant":
                sleeping = active is not None
            else:
                active, sleeping = None, False
            edge = -1 if event == "open" else LAST
            at = t, packet if packet is not None else edge, edge
            if channels is not None:
                channels[actor].append((at, event, row.get("channel_index", -1)))
            if not wake:
                yield actor, at, row


class Actors:
    """Index only a unique opening and its validated wakes within one population."""

    def __init__(self, rows=(), *, include_static=False, optional_channel=False):
        self.opens, self.closes = {}, {}
        self.conflicts = set()
        self.wake_ordinals = set()
        self._static, self._optional = include_static, optional_channel
        self._channels = defaultdict(list)
        self._sleep = set()
        self._wakes = set()
        for index, row in enumerate(rows):
            self.add(index, row)

    @classmethod
    def read(cls, export, *, include_static=False):
        source = export if isinstance(export, Export) else Export(Path(export), {})
        registry = cls(include_static=include_static)
        for index, row in source.records("actors", ACTORS, text=("event", "class_path")):
            registry.add(index, row)
        return registry

    def add(self, ordinal: int, row: dict) -> None:
        actor, kind = row["actor_net_guid"], row["event"]
        if actor is None or kind not in BOUNDARIES:
            return
        keys = ACTOR_COORDINATES
        if self._optional and "channel_index" not in row:
            keys = tuple(k for k in keys if k != "channel_index")
        require_u32_keys(ordinal, row, "actors", *keys)
        if not actor or (actor & 1 and not self._static):
            return
        point = dict(row, physical_row_ordinal=ordinal)
        current = self.opens.get(actor)
        history = self._channels[actor]
        if history and any(point[k] < history[-1][k] for k in ("time_ms", "packet_id")):
            self.conflicts.add(actor)
        if current and point.get("class_path") is not None and point["class_path"] != current["class_path"]:
            self.conflicts.add(actor)
        if kind == "open":
            if actor in self._sleep and point.get("class_path") == current["class_path"]:
                self._sleep.remove(actor)
                self._wakes.add(actor)
                self.wake_ordinals.add(ordinal)
            elif current is not None:
                self.conflicts.add(actor)
            else:
                self.opens[actor] = point
        elif kind == "dormant":
            if current:
                self._sleep.add(actor)
        else:
            if actor in self.closes:
                self.conflicts.add(actor)
            self._sleep.discard(actor)
            self.closes[actor] = point
        if history and kind != "open" and point.get("channel_index") != history[-1].get("channel_index"):
            self.conflicts.add(actor)
        history.append(point)

    @property
    def dormant_guids(self):
        return self._wakes | self._sleep

    @property
    def wakes(self):
        return len(self.wake_ordinals)

    def woken(self, actor):
        return actor in self._wakes

    def last_channel(self, actor):
        return self._channels[actor][-1].get("channel_index")

    def at(self, actor, row):
        t, p = row.get("time_ms"), row.get("packet_id")
        if not is_u32(actor) or not is_u32(t) or not is_u32(p) or actor in self.conflicts:
            return None
        start, end = self.opens.get(actor), self.closes.get(actor)
        if (not start or start["time_ms"] > t or start["packet_id"] > p
                or (not actor & 1 and not start["class_path"])
                or (end and (end["time_ms"] < t or end["packet_id"] < p))):
            return None
        if actor in self._wakes:
            for edge in reversed(self._channels[actor]):
                if edge["event"] == "open" and edge["time_ms"] <= t and edge["packet_id"] <= p:
                    return dict(start, channel_index=edge.get("channel_index"))
        return start

    def on_channel(self, row):
        actor, channel = row["actor_net_guid"], row["channel_index"]
        first = self.at(actor, row)
        if not first or not is_u32(channel):
            return None
        if first.get("channel_index") != channel and not (self._optional and first.get("channel_index") is None):
            return None
        history = self._channels[actor]
        if len(history) == 1:
            return first
        for edge in reversed(history):
            if edge["event"] == "close":
                continue
            if edge["time_ms"] <= row["time_ms"] and edge["packet_id"] <= row["packet_id"]:
                if edge["event"] == "dormant" and (edge["time_ms"], edge["packet_id"]) != (row["time_ms"], row["packet_id"]):
                    return None
                return first
        return None


def checkpoint_registries(export, scopes, *, include_static=False, labels=None):
    wanted = set(scopes)
    if not all(map(is_u32, wanted)):
        raise InputError("invalid checkpoint scope")
    actors = {k: Actors(include_static=include_static) for k in wanted}
    guids = {k: {} for k in wanted}
    labels = {} if labels is None else labels
    if wanted:
        source = Export(Path(export), {})
        for table in ("checkpoint_actors", "checkpoint_net_guids"):
            for i, row in source.records(table, text=("class_path", "path", "event", "checkpoint_id")):
                require_u32_keys(i, row, table, "checkpoint_index")
                key = row["checkpoint_index"]
                if key not in wanted:
                    continue
                if "checkpoint_id" in row:
                    snapshot_index(row, labels)
                if table.endswith("_actors"):
                    actors[key].add(i, row)
                else:
                    require_u32_keys(i, row, table, "net_guid")
                    guid, outer = row["net_guid"], row["outer_net_guid"]
                    if guid in guids[key] or (outer is not None and not is_u32(outer)):
                        raise InputError("ambiguous or invalid checkpoint NetGUID")
                    guids[key][guid] = row["path"], outer
    return guids, actors


def snapshot_evidence(export, manifest, paths, rows, *, labels=None, extra_indices=(), include_static=False):
    """Bind all tables by checkpoint index and keep their label agreement mandatory."""
    from .replication_schema import read_declarations

    known = {} if labels is None else labels
    wanted = set(extra_indices)
    for _, row in rows:
        wanted.add(snapshot_index(row, known))
    declarations = read_declarations(export, manifest, paths, labels=known)
    ids, actors = checkpoint_registries(export, wanted, labels=known, include_static=include_static)
    return declarations, ids, actors


def _nearby(actors, times, points):
    """Retain requested windows plus neighbors on both sides to preserve ties."""
    import numpy as np

    keep = np.zeros(len(times), dtype=bool)
    order = np.argsort(actors, kind="stable")
    keys, starts = np.unique(actors[order], return_index=True)
    ends = [*starts[1:], len(order)]
    for actor, start, end in zip(keys, starts, ends, strict=True):
        targets = points.get(int(actor))
        if targets is None:
            continue
        positions = order[start:end]
        clock = times[positions]
        first = targets.searchsorted(int(clock[0]) - BRACKET_MS)
        last = targets.searchsorted(int(clock[-1]) + BRACKET_MS, side="right")
        relevant = targets[max(0, first - 1):last + 1]
        left = np.maximum(0, clock.searchsorted(relevant - BRACKET_MS) - 2)
        right = np.minimum(len(clock), clock.searchsorted(relevant + BRACKET_MS, side="right") + 2)
        # A difference array avoids repeatedly visiting densely overlapping windows.
        covered = np.zeros(len(positions) + 1, dtype=np.int64)
        np.add.at(covered, left, 1)
        np.add.at(covered, right, -1)
        keep[positions] = covered[:-1].cumsum() > 0
    return np.flatnonzero(keep)


class Movement:
    """Packet adjacency is necessary but insufficient for a movement bracket."""
    BATCH_SIZE = 65536
    INTS = ("character_net_guid", "packet_id", "time_ms", "timestamp")
    FLOATS = ("pos_x", "pos_y", "pos_z", "vel_x", "vel_y", "vel_z", "yaw")

    def __init__(self, table):
        import numpy as np
        import pyarrow as pa

        self.data = {}
        self.ordinals = None
        for key in self.INTS + self.FLOATS:
            column = table[key]
            if key in self.INTS:
                if column.null_count or not pa.types.is_integer(column.type):
                    raise InputError("invalid movement key")
                column = column.cast(pa.uint32())
            elif not (pa.types.is_floating(column.type) or pa.types.is_integer(column.type)):
                raise InputError("invalid movement measurement")
            self.data[key] = column.to_numpy()
        keys = (self.data[self.INTS[0]].astype(np.uint64) << 32) | self.data["packet_id"]
        self.order = np.argsort(keys, kind="stable")
        self.keys = keys[self.order]

    @classmethod
    def _selected(cls, file, columns, queries):
        import numpy as np

        from ._io import check_cancel

        by_actor = defaultdict(set)
        for actor, time in queries:
            by_actor[actor].add(time)
        targets = {k: np.array(sorted(times), dtype=np.int64) for k, times in by_actor.items()}
        batches, indices = [], []
        offset = prior_time = prior_packet = 0
        for batch in file.iter_batches(columns=columns, batch_size=cls.BATCH_SIZE, use_threads=False):
            check_cancel()
            if not len(batch):
                continue
            actors, packets, times, _ = (u32_column(batch, key).to_numpy() for key in cls.INTS)
            if (times[0] < prior_time or packets[0] < prior_packet
                    or np.any(times[:-1] > times[1:]) or np.any(packets[:-1] > packets[1:])):
                return None
            prior_time, prior_packet = times[-1], packets[-1]
            selected = _nearby(actors, times, targets)
            if len(selected) or not batches:
                batches.append(batch.take(selected))
                indices.append(selected + offset)
            offset += len(batch)
        if offset != file.metadata.num_rows:
            raise InputError("inconsistent movement metadata")
        return (batches, np.concatenate(indices)) if batches else None

    @classmethod
    def read(cls, export, *, queries=None):
        import pyarrow as pa

        columns = [*cls.INTS, *cls.FLOATS]
        with projected_file(Path(export) / "movement.parquet", columns) as file:
            kept = cls._selected(file, columns, queries) if queries is not None else None
            if kept is None:
                return cls(file.read(columns=columns, use_threads=False))
            batches, ordinals = kept
            result = cls(pa.Table.from_batches(batches))
            result.ordinals = ordinals
            return result

    def _sample(self, index):
        n = int(self.order[index])
        values = {key: column.item(n) for key, column in self.data.items()}
        if all(math.isfinite(values[name]) for name in self.FLOATS):
            return dict(values, physical_row_ordinal=n if self.ordinals is None else int(self.ordinals[n]))
        return None

    def bracket(self, actor, row):
        packet, time = row["packet_id"], row["time_ms"]
        if not all(map(is_u32, (actor, packet, time))):
            return None
        query = (actor << 32) | packet
        j = bisect_left(self.keys, query)
        if (not 0 < j < len(self.keys) or self.keys[j] == query
                or (j > 1 and self.keys[j - 1] == self.keys[j - 2])
                or (j + 1 < len(self.keys) and self.keys[j + 1] == self.keys[j])):
            return None
        left, right = self._sample(j - 1), self._sample(j)
        if (left and right and left["character_net_guid"] == actor == right["character_net_guid"]
                and left["physical_row_ordinal"] < right["physical_row_ordinal"]
                and right["timestamp"] == left["timestamp"] + 1
                and left["time_ms"] <= time <= right["time_ms"] <= left["time_ms"] + BRACKET_MS):
            return left, right
        return None

    def effect(self, event, row):
        pair = self.bracket(event["actor_net_guid"], row)
        if pair is None:
            return None
        a, b = pair
        x, y, _ = event["position"]
        return dict(previous=a, next=b, previous_xy_distance_cm=math.hypot(a["pos_x"] - x, a["pos_y"] - y),
                    yaw_matches_next=abs(math.remainder(event["yaw_degrees"] - b["yaw"], 360)) < 2e-5,
                    upward_transition=abs(a["vel_z"]) < 10 and b["vel_z"] > 250,
                    landing_transition=a["vel_z"] < -100 and abs(b["vel_z"]) < 10)

def lifetime_index(history, position):
    from bisect import bisect_right
    from operator import itemgetter

    return bisect_right(history, position, key=itemgetter(0))


class Boundaries:
    """Allow multiple lifetimes per actor, with separate channel windows for wakes."""

    def __init__(self, source):
        self.events, self.channels = defaultdict(list), defaultdict(list)
        for actor, at, row in boundaries(source, channels=self.channels):
            if row["event"] != "dormant":
                self.events[actor].append((at, row["event"], row["class_path"]))
        for index in (self.events, self.channels):
            for seq in index.values():
                seq.sort(key=lambda point: point[0])

    def channel_matches(self, actor, position, channel):
        history = self.channels.get(actor, ())
        k = lifetime_index(history, position)
        if not k:
            return False
        (start, first, _), action, expected = history[k - 1]
        ms, packet, _ = position
        if action != "open" or first > packet or first == packet and start != ms:
            return False
        if k < len(history):
            (end, last, _), closing, _ = history[k]
            if last != -1 and (last < packet or last == packet and (end != ms or closing == "open")):
                return False
        if expected == -1:
            return None
        return is_u32(channel) and expected == channel
