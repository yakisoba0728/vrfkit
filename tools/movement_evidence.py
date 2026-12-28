"""Physical actor rows by population and movement rows from the main stream."""
from __future__ import annotations

from bisect import bisect_left
from contextlib import ExitStack, closing, contextmanager
import math
from tempfile import TemporaryFile

import numpy as np
import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from domain_lifetimes import LIFETIME_COLUMNS, Dormancy, channel_opening, class_changed
from export_scan import is_u32, projected_batches
from replication_schema import read_declarations, snapshot_index
from wire_bits import (CP_FIELDS, InputError, checkpoint_labels, column_records, movement_key,
                       projected_file, require_checkpoint_keys, require_projection, require_u32_keys,
                       rows_at, selected_batches, sorted_u32, uint32_column)


class Actors:
    """Locate one unambiguous lifetime in a single population.

    Open and close packet IDs disambiguate events with the same millisecond.
    Never infer an actor from a channel number or a later open. A wake-up after
    dormancy continues the lifetime (domain_lifetimes): `opens` keeps the first
    open, and `at` returns it with the channel in force at the queried row.
    """

    def __init__(self, rows=(), *, include_static=False, optional_channel=False):
        self.opens, self.closes = {}, {}
        self.conflicts = set()
        self._include_static = include_static
        self._optional_channel = optional_channel
        self._dormancy = Dormancy()
        self.wake_ordinals = set()
        self._channel_events = {}  # Only actors that release a channel without closing.
        self._woken = {}  # actor -> [(packet_id, time_ms, open record on the new channel)]
        for i, row in enumerate(rows):
            self.add(i, row)

    def add(self, ordinal, row):
        """Ingest a row using its position before filtering or partitioning."""
        actor, event = row["actor_net_guid"], row["event"]
        if actor is None or event not in ("open", "close", "dormant"):
            return
        keys = ("actor_net_guid", "packet_id", "time_ms", "channel_index")
        # Some reduced actor projections lack the column. A present null is still invalid.
        if self._optional_channel and "channel_index" not in row:
            keys = keys[:-1]
        require_u32_keys(ordinal, row, "actors", *keys)
        if not actor or (actor & 1 and not self._include_static):
            return
        if event != "open" and actor in self.opens and class_changed(self.opens[actor], row):
            self.conflicts.add(actor)
        woke = self._dormancy.continues(actor, event)
        if event == "dormant" and actor in self.opens and actor not in self._channel_events:
            opened = self.opens[actor]
            self._channel_events[actor] = [(opened["physical_row_ordinal"], opened)]
        if actor in self._channel_events:
            self._channel_events[actor].append((ordinal, row))
        if event == "dormant":
            return
        if woke and row["class_path"] == self.opens[actor]["class_path"]:
            self.wake_ordinals.add(ordinal)
            view = {**self.opens[actor], "channel_index": row.get("channel_index")}
            self._woken.setdefault(actor, []).append((row["packet_id"], row["time_ms"], view))
            return
        index = self.opens if event == "open" else self.closes
        if actor in index:
            self.conflicts.add(actor)
        index[actor] = {**row, "physical_row_ordinal": ordinal}

    @classmethod
    def read(cls, export, *, include_static=False):
        with closing(projected_batches(export / "actors.parquet", LIFETIME_COLUMNS)) as batches:
            rows = (row for batch in batches for row in column_records(batch, LIFETIME_COLUMNS))
            try:
                return cls(rows, include_static=include_static)
            except InputError:
                # A late Parquet error used to precede per-row validation.
                for _ in batches:
                    pass
                raise

    @property
    def dormant_guids(self):
        """Actors with at least one channel release, including those never woken."""
        return self._channel_events.keys()

    @property
    def wakes(self):
        """Wake-up opens that continued a lifetime."""
        return len(self.wake_ordinals)

    def woken(self, actor):
        return actor in self._woken

    def last_channel(self, actor):
        """The channel of the actor's latest wake-up, or of its open."""
        views = self._woken.get(actor)
        return (views[-1][2] if views else self.opens[actor]).get("channel_index")

    def on_channel(self, row):
        """Resolve the writing actor using both clocks and its current channel."""
        channel = row["channel_index"]
        opened = self.at(row["actor_net_guid"], row)
        if not opened or not is_u32(channel):
            return None
        current = opened.get("channel_index")
        events = self._channel_events.get(row["actor_net_guid"])
        if events and not channel_opening(events, row, allow_close=True, allow_open_packet=True,
                                          require_channel=current is not None):
            return None
        return opened if channel == current or (self._optional_channel and current is None) else None

    def at(self, actor, row):
        if not is_u32(actor) or not is_u32(row["packet_id"]) or not is_u32(row["time_ms"]):
            return None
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
                    or end.get("channel_index") != last.get("channel_index")):
            return None
        return found


def checkpoint_registries(export, scopes, *, include_static=False, labels=None):
    """Load selected snapshots, retaining global actor row ordinals."""
    guids = {i: {} for i in scopes}
    if not guids:
        return {}, {}
    if not all(map(is_u32, guids)):
        raise InputError("invalid checkpoint_index in requested snapshots")
    wanted = sorted_u32(guids)
    labels = {} if labels is None else labels

    def mask(batch):
        require_checkpoint_keys(batch, "checkpoint_index")
        return pc.is_in(uint32_column(batch["checkpoint_index"], "checkpoint_index", "checkpoint"), wanted)

    def selected(name, columns, *, as_tuple=False):
        path = export / ("checkpoint_" + name + ".parquet")
        keys = ["checkpoint_index", *columns]
        with projected_file(path, keys) as source:
            for ordinal, batch, keep in selected_batches(
                    source, [*keys, "checkpoint_id"], mask, probe_columns=["checkpoint_index"]):
                checkpoint_labels(batch, labels, keep)
                yield from rows_at(batch.select(keys), pc.indices_nonzero(keep), ordinal,
                                   tuple_columns=keys if as_tuple else None)

    for _, (index, guid, path, outer) in selected("net_guids", ["net_guid", "path", "outer_net_guid"],
                                                 as_tuple=True):
        if not is_u32(guid) or outer is not None and not is_u32(outer):
            raise InputError("invalid net_guid or outer_net_guid in checkpoint registry")
        registry = guids[index]
        if guid in registry:
            raise ValueError("Checkpoint NetGUID repeated in one registry")
        registry[guid] = path, outer
    actors = {i: Actors(include_static=include_static) for i in guids}
    for ordinal, row in selected("actors", LIFETIME_COLUMNS):
        actors[row["checkpoint_index"]].add(ordinal, row)
    return guids, actors


SNAPSHOT_LABELS = ("checkpoint_index", "checkpoint_id")
SNAPSHOT_BATCH_ROWS = 8192
SNAPSHOT_MEMORY_ROWS = 4096
SNAPSHOT_MEMORY_BYTES = 2 << 20


def _numbered_rows(batches, columns, select):
    for batch in batches:
        if select is not None:
            positions = pc.indices_nonzero(select(batch))
            if not len(positions):
                continue
            if len(positions) != len(batch):
                batch = batch.take(positions)
        indices = batch.column(0).to_numpy()
        names = batch.column_names[1:]
        if columns is not None:
            names = [name for name in names if name in columns]
        yield from zip(indices.tolist(), column_records(batch.select(names)), strict=True)


@contextmanager
def checkpoint_rows(export, mask, probe, *, required=False):
    """Yield a sequential reader factory for scope discovery and decoding.

    Every pass sees the same selected rows. Keep small populations as Arrow
    batches. A larger one uses a single private IPC stream, closed by
    the caller's context even when decoding or publication stops mid-batch.
    """
    pending = []
    size = count = 0
    scratch = None
    with ExitStack() as files:
        with pq.ParquetFile(export / "checkpoint_fields.parquet", pre_buffer=False) as source, ExitStack() as writers:
            require_projection(source, CP_FIELDS, optional=not required)
            for base, batch, selected in selected_batches(
                    source, CP_FIELDS, mask, probe_columns=probe, batch_size=SNAPSHOT_BATCH_ROWS):
                positions = pc.indices_nonzero(selected)
                if not len(positions):
                    del positions, batch, selected
                    continue
                hits = batch.take(positions)
                indices = pc.add(positions, pa.scalar(base, type=positions.type))
                numbered = pa.record_batch([indices, *hits.columns], names=["ordinal", *hits.column_names])
                count += len(numbered)
                size += numbered.get_total_buffer_size()
                if scratch is None and (count > SNAPSHOT_MEMORY_ROWS or size > SNAPSHOT_MEMORY_BYTES):
                    scratch = files.enter_context(TemporaryFile())
                    writer = writers.enter_context(pa.ipc.new_stream(scratch, numbered.schema))
                    if pending:
                        writer.write_table(pa.Table.from_batches(pending))
                        pending.clear()
                if scratch is None:
                    pending.append(numbered)
                else:
                    writer.write_batch(numbered)
                del numbered, hits, indices, positions, batch, selected

        def read(columns=None, *, select=None):
            if scratch is None:
                yield from _numbered_rows(pending, columns, select)
            else:
                scratch.seek(0)
                with pa.ipc.open_stream(scratch) as batches:
                    yield from _numbered_rows(batches, columns, select)

        yield read


def snapshot_evidence(export, manifest, paths, rows, *, labels=None, extra_indices=(), include_static=False):
    """Join selected field rows to their own declarations, NetGUIDs and actor openings.

    Track labels across every table accessed by this reader. Keep the set of
    registries to read independent of any additional scopes in declarations.
    """
    labels = {} if labels is None else labels
    indices = {snapshot_index(row, labels) for _, row in rows}
    indices.update(extra_indices)
    declared = read_declarations(export, manifest, paths, labels=labels)
    guids, actors = checkpoint_registries(export, indices, labels=labels, include_static=include_static)
    return declared, guids, actors


def _stable_order(keys):
    """Group rows stably and keep only the width needed for physical indices."""
    order = np.argsort(keys, kind="stable")
    # A permutation of n rows only needs to represent indices through n - 1.
    if len(order) <= 1 << 31:
        order = order.astype(np.int32, copy=False)
    return order


def sorted_index(keys):
    order = _stable_order(keys)
    return order, keys[order]


BRACKET_MS = 25


def _target_groups(characters, targets):
    # Avoid sorting a batch for the usual handful of pawns. With many
    # targets, group once, keeping physical order inside each character.
    if len(targets) < 64 or not all(map(is_u32, targets)):
        for actor, queries in targets.items():
            yield np.flatnonzero(characters == actor), queries
        return
    order, grouped = sorted_index(characters)
    actors = np.fromiter(targets, dtype=np.uint32)
    starts = grouped.searchsorted(actors)
    ends = grouped.searchsorted(actors, side="right")
    for start, end, queries in zip(starts, ends, targets.values(), strict=True):
        yield order[start:end], queries


def _point_positions(characters, times, targets):
    """Keep the 25-ms bracket window and two neighbors on each side.

    Pick neighbors per batch too, even for a target in an adjacent batch.
    The earlier packet may be arbitrarily far back, and a second neighbor
    can turn a seemingly unique packet into a tie.
    """
    keep = np.zeros(len(times), dtype=bool)
    for positions, queries in _target_groups(characters, targets):
        if not positions.size:
            continue
        stamps = times[positions]
        # Outside the batch, just the closest query on either side suffices.
        lo, hi = queries.searchsorted([int(stamps[0]) - BRACKET_MS, int(stamps[-1]) + BRACKET_MS + 1])
        points = queries[max(0, lo - 1):hi + 1]
        starts = stamps.searchsorted(points - BRACKET_MS)
        ends = stamps.searchsorted(points + BRACKET_MS, side="right")
        for start, end in zip(starts, ends):
            keep[positions[max(0, start - 2):end + 2]] = True
    return np.flatnonzero(keep)


def movement_batches(source, columns, batch_size, mismatch):
    """Keep physical ordinals within the declared track even on sparse scans."""
    size = source.metadata.num_rows
    start = 0
    for batch in source.iter_batches(batch_size=batch_size, columns=list(columns), use_threads=False):
        end = start + len(batch)
        if end > size:
            raise mismatch
        if end > start:
            yield start, end, batch
        start = end
    if start != size:
        raise mismatch


class Movement:
    """Read the character's adjacent packets, preserving physical ordinals.

    Timestamp is the movement clock. The packet time is a different clock
    and matching only the nearest millisecond can pick the wrong sample.
    """

    BATCH_SIZE = 65536
    INTS = ("character_net_guid", "packet_id", "time_ms", "timestamp")
    FLOATS = ("pos_x", "pos_y", "pos_z", "vel_x", "vel_y", "vel_z", "yaw")

    def __init__(self, table):
        self._ordinals = None
        self.data = {k: movement_key(table, k).to_numpy() for k in self.INTS}
        for name in self.FLOATS:
            values = table[name].to_numpy()
            if values.dtype.kind not in "fiu":
                raise InputError(f"expected numeric movement measurements in {name!r}")
            self.data[name] = values
        packets = self.data["packet_id"]
        if np.any(packets[1:] < packets[:-1]):
            self.order, self.keys = sorted_index(self._actor_keys("packet_id"))
        else:
            # Stable grouping preserves packet order, including duplicate packets.
            self.order = _stable_order(self.data["character_net_guid"])
            self.keys = self.data["character_net_guid"][self.order].astype(np.uint64)
            self.keys <<= 32
            self.keys |= packets[self.order]

    def _actor_keys(self, column):
        """Pack two validated u32s in a single new buffer, leaving Arrow views intact."""
        keys = self.data["character_net_guid"].astype(np.uint64)
        keys <<= 32
        keys |= self.data[column]
        return keys

    @classmethod
    def _neighborhoods(cls, source, columns, mismatch, targets):
        """Drop all selected batches and ordinals before falling back to a full read."""
        batches, ordinals = [], []
        last_packet = last_time = 0
        for offset, _, batch in movement_batches(source, columns, cls.BATCH_SIZE, mismatch):
            actors, packets, times, _ = (movement_key(batch, k).to_numpy() for k in cls.INTS)
            if (packets[0] < last_packet or times[0] < last_time
                    or np.any(packets[1:] < packets[:-1]) or np.any(times[1:] < times[:-1])):
                return None
            last_packet, last_time = packets[-1], times[-1]
            positions = _point_positions(actors, times, targets)
            if positions.size or not batches:
                batches.append(batch.take(positions))
                ordinals.append(offset + positions)
        return (batches, ordinals) if batches else None

    @classmethod
    def read(cls, export, *, queries=None):
        """Optionally index only neighborhoods of (character, time_ms) points.

        Supply every time to be queried, including shifted controls. Check
        every coordinate even on skipped rows. Unordered files need the full
        stable packet sort and the subclass's original clock checks.
        """
        path = export / "movement.parquet"
        columns = list(cls.INTS + cls.FLOATS)
        mismatch = InputError("movement row count differs from Parquet metadata")
        if queries is None:
            with projected_file(path, columns) as source:
                schema, size = source.schema_arrow, source.metadata.num_rows
                # On the writer's fixed-width non-nullable schema, build the
                # final NumPy arrays directly and release each input batch.
                types = {name: np.uint32 if name in cls.INTS else np.float32 for name in columns}
                if not all(schema.field(k).type == pa.from_numpy_dtype(kind) and not schema.field(k).nullable
                           for k, kind in types.items()):
                    return cls(source.read(columns=columns, use_threads=False))
                data = {k: np.empty(size, dtype=kind) for k, kind in types.items()}
                for start, end, batch in movement_batches(source, columns, cls.BATCH_SIZE, mismatch):
                    for name, array in data.items():
                        array[start:end] = batch[name].to_numpy()
                return cls(pa.table(data))
        points = {}
        for actor, time in queries:
            points.setdefault(actor, set()).add(time)
        targets = {a: np.array(sorted(ts), dtype=np.int64) for a, ts in points.items()}
        del points
        with projected_file(path, columns) as source:
            kept = cls._neighborhoods(source, columns, mismatch, targets)
            del targets
            if kept is None:
                return cls(source.read(columns=columns, use_threads=False))
        batches, ordinals = kept
        result = cls(pa.Table.from_batches(batches))
        result._ordinals = np.concatenate(ordinals)
        return result

    def _ordinal(self, i):
        return int(i if self._ordinals is None else self._ordinals[i])

    def _sample(self, index):
        i = int(self.order[index])
        sample = {k: column.item(i) for k, column in self.data.items()}
        if all(math.isfinite(sample[k]) for k in self.FLOATS):
            return {"physical_row_ordinal": self._ordinal(i), **sample}
        return None

    def bracket(self, actor, row):
        if not is_u32(actor) or not is_u32(row["packet_id"]) or not is_u32(row["time_ms"]):
            return None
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
                or after["time_ms"] - before["time_ms"] > BRACKET_MS):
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
