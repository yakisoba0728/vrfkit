"""Main-stream smoke fields, spawn coordinates and adjacent movement packets."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from contextlib import closing
import math

import numpy as np
import pyarrow as pa
import pyarrow.compute as pc

from extract_section_observations import FIELDS
from movement_evidence import Movement
from smoke_fields import (MACHINE, MACHINES, MOVING, PAWNS, POSE, PROJECTILES, RPC, STATES,
                          ZONES, Decoder, pose_slot)
from smoke_links import SHIFT
from wire_bits import PendingTuples, WireError, iter_selected, text_mask

PROBE = ["actor_net_guid", "object_net_guid", "group_path", "field_name", "handle"]
MOBILE = set(PROJECTILES.values()) | set(ZONES.values())


def spawns(export, actors):
    columns = ["actor_net_guid", "class_path", "time_ms", "packet_id", "channel_index", "event",
               "spawn_x", "spawn_y", "spawn_z"]
    mobile = pa.array(sorted(MOBILE))
    coords = {}
    for i, row in iter_selected(
            export / "actors.parquet", columns,
            lambda b: text_mask(b, "class_path", pc.is_in, mobile)):
        # A wake changes the channel without supplying a new spawn.
        if row["event"] != "open" or i in actors.wake_ordinals:
            continue
        a = row["actor_net_guid"]
        point = tuple(row["spawn_"+k] for k in "xyz")
        valid = actors.at(a, row)
        if (not valid or a & 1 or valid["physical_row_ordinal"] != i or valid["class_path"] != row["class_path"]
                or valid["channel_index"] != row["channel_index"] or valid["packet_id"] != row["packet_id"]
                or valid["time_ms"] != row["time_ms"] or not all(v is not None and math.isfinite(v) for v in point)):
            raise WireError("smoke_spawn")
        coords[a] = point
    return coords


def _mask(roster):
    paths = {a: r["class_path"] for a, r in roster.actors.opens.items()}
    items = {a for a, g in paths.items() if g in PAWNS}
    objects = {o for o, (path, outer) in roster.registry.items() if outer in items and path in MACHINES}

    def guids(keys):
        return pa.array(sorted(keys), type=pa.uint32())

    machines = guids(objects)
    item_set = guids(items)
    pawns = guids(a for a, g in paths.items() if g in PAWNS.values())
    moving = guids(a for a, g in paths.items() if g in MOBILE)
    motion_paths = pa.array(sorted(MOBILE))
    marked = pa.array(sorted(RPC))
    pawn_paths = pa.array(sorted(PAWNS.values()))
    flight_names = pa.array(sorted(set(MOVING).union(*RPC.values())))
    flight_slots = pa.array(sorted(v[0] for v in MOVING.values()))
    machine_names = pa.array(sorted(STATES))
    machine_slots = pa.array(sorted(v[0] for v in STATES.values()))
    pose = pose_slot(roster.build)

    def select(batch):
        a, obj, h = (batch.column(k) for k in ("actor_net_guid", "object_net_guid", "handle"))
        both, either = pc.and_kleene, pc.or_kleene
        # Mage shields also carry an AresAttributeSet with overlapping
        # handles. The actor fallback applies only to the actor payload.
        mobile = either(both(pc.is_in(a, moving), pc.is_null(obj)),
                        text_mask(batch, "group_path", pc.is_in, motion_paths))
        flight = both(mobile, either(
            text_mask(batch, "field_name", pc.is_in, flight_names),
            pc.is_in(h, flight_slots)))
        rpc = text_mask(batch, "group_path", pc.is_in, marked)
        pawn = either(pc.is_in(a, pawns),
                      text_mask(batch, "group_path", pc.is_in, pawn_paths))
        held = both(pawn, either(
            text_mask(batch, "field_name", pc.equal, POSE),
            both(pc.is_null(obj), pc.equal(h, pose))))
        state = either(
            pc.is_in(obj, machines),
            both(pc.is_in(a, item_set),
                 text_mask(batch, "group_path", pc.equal, MACHINE)))
        control = both(state, either(
            text_mask(batch, "field_name", pc.is_in, machine_names),
            pc.is_in(h, machine_slots)))
        return either(either(flight, rpc), either(held, control))

    return select


def pending_rows(roster, limit_bytes):
    return PendingTuples(_mask(roster), FIELDS, limit_bytes=limit_bytes)


def observed(export, roster, *, pending=None):
    reader = Decoder(roster)
    path = export / "fields.parquet"
    rows = (iter_selected(path, FIELDS, _mask(roster), probe_columns=PROBE)
            if pending is None else pending.dict_rows(path))
    with closing(rows):
        for i, row in rows:
            yield reader.observe(i, row)


class Samples(Movement):
    """One same-ms sample strictly before the release packet, or an explicit tie."""

    FLOATS = (*Movement.FLOATS, "pitch")

    def __init__(self, table):
        super().__init__(table)
        self.times = self._actor_keys("time_ms")[self.order]
        if np.any(self.times[1:] < self.times[:-1]):
            raise WireError("smoke_movement_order")

    def pick(self, row, *, shifted=False):
        a = row["character_net_guid"]
        if not a:
            return [], None, None
        target = (a << 32) + row["time_ms"] + (SHIFT if shifted else 0)
        end = bisect_right(self.times, target)
        if shifted and end and target - int(self.times[end-1]) <= 8:
            target = int(self.times[end-1])
        start = bisect_left(self.times, target)
        indices = [i for i in range(start, end) if self.times[i] >> np.uint64(32) == a
                   and (shifted or self.keys[i] < (a << 32) + row["packet_id"])]
        candidates = [self._ordinal(self.order[i]) for i in indices]
        if len(indices) != 1:
            return candidates, None, None
        i = indices[0]
        current = self._sample(i)
        if not current:
            raise WireError("smoke_movement_value")
        prior = None
        if i and (i < 2 or self.keys[i-2] != self.keys[i-1]):
            prev = self._sample(i-1)
            if prev and prev["character_net_guid"] == a:
                prior = prev
        return candidates, current, prior
