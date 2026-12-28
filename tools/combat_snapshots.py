"""Compare checkpoint K/D/A with the same main-stream player and component.

Use build(directory) on an export with checkpoints. The two clocks share
milliseconds, never ordinals or packet numbers. Every comparison keeps the
last actual write at or before the saved frame. Missing writes stay unknown.
"""
from __future__ import annotations

from bisect import bisect_right
from collections import defaultdict
from dataclasses import dataclass
from operator import attrgetter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest
from combat_actors import COUNTERS, SCORES, Roster
import combat_stream
from movement_evidence import snapshot_evidence
from player_identity import PLAYER_STATE_GROUPS
from replication_schema import Declarations
from wire_bits import (CP_FIELDS, FIELDS, WireError, field_scope, iter_selected,
                       require_field_clock, text_mask)


@dataclass(frozen=True)
class Write:
    row: int
    time_ms: int
    packet: int
    channel: int
    player: int
    component: int
    counter: str
    value: int
    checkpoint: int | None = None

    @property
    def series(self):
        return self.player, self.component, self.counter


@dataclass(frozen=True)
class Snapshot:
    saved: Write
    prior: Write | None
    following: Write | None

    @property
    def agrees(self):
        """Whether this value matches through the saved frame, if comparable."""
        return self.prior.value == self.saved.value if self.prior else None

    @property
    def next_millisecond(self):
        """Independent timing diagnostic. A later value never replaces prior."""
        return bool(self.following and self.following.time_ms == self.saved.time_ms + 1
                    and self.following.value == self.saved.value)


class History:
    """Local K/D/A evidence ordered by physical row within each stream."""

    def __init__(self, main, saved):
        self.main = tuple(main)
        series = defaultdict(list)
        for write in self.main:
            rows = series[write.series]
            if (write.checkpoint is not None or (rows and (
                    rows[-1].row >= write.row or rows[-1].packet > write.packet
                    or rows[-1].time_ms > write.time_ms))):
                raise WireError("counter_order")
            rows.append(write)
        snapshots = []
        seen = set()
        for write in saved:
            key = (write.checkpoint, write.series)
            if write.checkpoint is None or key in seen:
                raise WireError("counter_snapshot")
            seen.add(key)
            rows = series.get(write.series, ())
            split = bisect_right(rows, write.time_ms, key=attrgetter("time_ms"))
            snapshots.append(Snapshot(write, rows[split - 1] if split else None,
                                      rows[split] if split < len(rows) else None))
        self.snapshots = tuple(snapshots)

    def for_counter(self, player, counter):
        """Select saved rows without collapsing distinct components."""
        return (x for x in self.snapshots if x.saved.player == player and x.saved.counter == counter)

    def echoes_after(self, write, time_ms):
        """Exact repeats strictly after a hit while write is still the latest."""
        return (x for x in self.for_counter(write.player, write.counter)
                if x.saved.time_ms > time_ms and x.prior == write and x.agrees)


def _rows(export, saved):
    path, columns = (("checkpoint_fields.parquet", CP_FIELDS) if saved else ("fields.parquet", FIELDS))
    slots = pa.array([h for h, _ in COUNTERS.values()], pa.uint32())
    names = pa.array(list(COUNTERS))

    def mask(batch):
        group = text_mask(batch, "group_path", pc.equal, SCORES)
        selected = pc.or_kleene(text_mask(batch, "field_name", pc.is_in, names),
                                pc.is_in(batch.column("handle"), slots))
        return pc.and_(group, selected)

    return iter_selected(export / path, columns, mask, probe_columns=["group_path", "field_name", "handle"])


def _write(roster, i, row, checkpoint=None):
    require_field_clock(i, row)
    if (not field_scope(row, checkpoint) or row["field_name"] not in COUNTERS
            or row["group_path"] != SCORES or not row["actor_net_guid"]):
        raise WireError("counter_source")
    sample = roster.observe(i, row)
    if sample["status"] != "decoded":
        raise WireError(sample["status"])
    return Write(i, row["time_ms"], row["packet_id"], row["channel_index"], row["actor_net_guid"],
                 row["object_net_guid"], row["field_name"], sample["value"], checkpoint)


def build(directory):
    """Read checked K/D/A writes and snapshots. Refuse ambiguous sources."""
    export = Path(directory)
    manifest = load_manifest(export)
    main = combat_stream.roster(export, manifest)
    writes = [_write(main, i, row) for i, row in _rows(export, False)]
    rows = list(_rows(export, True))
    groups, registries, actors = snapshot_evidence(export, manifest, {*PLAYER_STATE_GROUPS, SCORES}, rows)
    rosters = {k: Roster(manifest["replay_build"], groups.get(k, Declarations()).members,
                         registries[k], population) for k, population in actors.items()}
    return History(writes, (_write(rosters[row["checkpoint_index"]], i, row, row["checkpoint_index"])
                            for i, row in rows))
