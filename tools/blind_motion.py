"""Align direct blind recipients with adjacent movement ticks and prior holds."""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from blind_assets import GUIDE
from blind_cues import BURST
import blind_geometry as geometry
from blind_populations import COLUMNS
from combat_reports import _typed
from effect_links import witness
from movement_evidence import Movement
import movement_timeline as controls
from smoke_geometry import height
from wire_bits import (WireError, finite_measurements, iter_selected, movement_key, pack_u32_keys,
                       require_u32_keys, text_mask)

POSE = ("pos_x", "pos_y", "pos_z", "yaw", "pitch")
SHIFT = 16
WINDOW = 210


def _direct(entry):
    people = entry["participants"]
    target = people and people["target"]
    link = entry["effects"]
    return (entry["checkpoint_index"] is None and entry["invalidated_at"] is None and target
            and not target["controlled_pawn"] and target["body"]["character_net_guid"] == entry["actor_net_guid"]
            and link["play_row"] is not None and link["location"] is not None)


def _tick(entry):
    return int(entry["values"]["StartNetMovementTime"] * 128)


def hold_mask(batch):
    name = text_mask(batch, "field_name", pc.equal, controls.HELD)
    crc = pc.equal(batch.column("compatible_checksum"), controls.CHECKSUM[controls.HELD])
    return pc.or_kleene(name, crc)


def _selected(export, entries, pending):
    # A tick recurs on other bodies and in other rounds. Select the
    # (actor, tick) pairs here, then check local times and uniqueness.
    actors, keys = set(), set()
    for entry in entries:
        a = entry["actor_net_guid"]
        actors.add(a)
        for offset in (-1, 0, SHIFT-1, SHIFT):
            n = _tick(entry) + offset
            if 0 <= n <= 0xFFFFFFFF:
                keys.add((a << 32) | n)
    ids, requests = pa.array(sorted(actors), pa.uint32()), pa.array(sorted(keys), pa.uint64())

    def holds(batch):
        return pc.and_kleene(pc.is_in(batch.column("actor_net_guid"), ids), hold_mask(batch))

    def requested(batch):
        key = pack_u32_keys(movement_key(batch, "character_net_guid"), movement_key(batch, "timestamp"))
        return pc.is_in(key, requests)

    probe = ["actor_net_guid", "field_name", "compatible_checksum"]
    path = export / "fields.parquet"
    fields = (iter_selected(path, COLUMNS, holds, probe_columns=probe)
              if pending is None else pending.dict_rows(path))
    samples = iter_selected(export / "movement.parquet", [*Movement.INTS, *POSE], requested,
                            probe_columns=["character_net_guid", "timestamp"])
    return fields, samples


def _pose(i, row, roster):
    try:
        _typed(row, "value_bool")
        value = controls.field(row, roster.build, roster.declared, roster.actors)
        status = "decoded"
    except WireError as exc:
        value, status = None, str(exc)
    result = dict(witness(row, i, value), status=status)
    if value is None:
        result["raw_bits_hex"] = None
    return result


def _profile(build, entry, track, cue):
    source = entry["values"]["CausingActor"]
    age = heading = None
    if (track and track["status"] == "decoded" and track["actor_net_guid"] == source
            and track["class_path"] in GUIDE.causers and track["projectile_net_guid"]):
        age = track["age_ms"]
    if cue and cue["status"] == "decoded":
        event = cue["event"]
        if event["source_net_guid"] == source and event["container_path"] == BURST:
            heading = event["yaw_degrees"]
    return geometry.profile(entry["config_path"], build, age_ms=age, heading=heading)


class Motion:
    def __init__(self, roster, fields, samples):
        self.roster = roster
        self.holds = [_pose(i, row, roster) for i, row in fields]
        self.by_body, self.samples = defaultdict(list), defaultdict(list)
        for row in self.holds:
            self.by_body[row["actor_net_guid"]].append(row)
        for i, row in samples:
            require_u32_keys(i, row, "movement", "time_ms", "packet_id")
            self.samples[row["character_net_guid"], row["timestamp"]].append(dict(row, movement_row_ordinal=i))

    @classmethod
    def read(cls, export, roster, entries, *, pending=None):
        direct = [e for e in entries if _direct(e)]
        if not direct:
            return cls(roster, (), ())
        fields, samples = _selected(export, direct, pending)
        with closing(fields), closing(samples):
            if pending is None:
                return cls(roster, fields, samples)
            actors = {e["actor_net_guid"] for e in direct}
            selected = ((i, row) for i, row in fields if row["actor_net_guid"] in actors)
            return cls(roster, selected, samples)

    def _align(self, entry, tick, pose, model):
        a = entry["actor_net_guid"]
        local = [[r for r in self.samples.get((a, k), ()) if abs(r["time_ms"] - entry["time_ms"]) <= WINDOW]
                 for k in (tick-1, tick)]
        result = dict(tick=tick, candidate_rows=[[r["movement_row_ordinal"] for r in seq] for seq in local],
                      samples=None, view=None, difference_s=None)
        if not all(len(seq) == 1 for seq in local):
            return dict(result, status="ambiguous" if any(len(seq) > 1 for seq in local) else "absent")
        before, after = (seq[0] for seq in local)
        if (before["movement_row_ordinal"] >= after["movement_row_ordinal"]
                or before["time_ms"] > after["time_ms"] or before["packet_id"] > after["packet_id"]
                or not all(self.roster.actors.at(a, r) for r in (before, after))
                or not finite_measurements(r[k] for r in (before, after) for k in POSE)):
            return dict(result, status="invalid_sample")
        result["samples"] = [before, after]
        view = geometry.view(model, entry["effects"]["location"], pose and pose["height_cm"], before, after)
        if view is None:
            return dict(result, status="unmodeled")
        difference = view["duration_s"] - entry["values"]["InitialDuration"]
        return dict(result, view=view, difference_s=difference, status="compared")

    def compare(self, entry, *, track=None, cue=None):
        if not _direct(entry):
            return None
        actor = entry["actor_net_guid"]
        pose = height(self.by_body[actor], dict(entry, physical_row_ordinal=entry["first_parent_ordinal"]))
        model = _profile(self.roster.build, entry, track, cue)
        tick = _tick(entry)
        return dict(pose=pose, aligned=self._align(entry, tick, pose, model),
                    shifted=self._align(entry, tick+SHIFT, pose, model))
