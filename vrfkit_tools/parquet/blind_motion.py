"""Exact adjacent movement ticks and a displaced-time control for direct recipients."""
from __future__ import annotations

from collections import defaultdict

from ..wire import finite_measurements, is_u32, require_u32_keys
from . import blind_geometry, movement_controls as controls
from .blind_assets import GUIDE
from .blind_cues import BURST
from .movement_evidence import Movement
from .reader import match_labels, pair_selector

POSE = ("pos_x", "pos_y", "pos_z", "yaw", "pitch")
SHIFT, WINDOW = 16, 210


def _eligible(entry):
    person = entry["participants"] and entry["participants"]["target"]
    effect = entry["effects"]
    return (entry["checkpoint_index"] is None and entry["invalidated_at"] is None and person
            and not person["controlled_pawn"] and person["body"]["character_net_guid"] == entry["actor_net_guid"]
            and effect["location"] is not None and effect["play_row"] is not None)


def _model(entry, track, cue, build):
    actor = entry["values"]["CausingActor"]
    age = heading = None
    if (track and track["status"] == "decoded" and track["actor_net_guid"] == actor
            and track["class_path"] in GUIDE.causers and track["projectile_net_guid"]):
        age = track["age_ms"]
    if cue and cue["status"] == "decoded":
        event = cue["event"]
        if event["source_net_guid"] == actor and event["container_path"] == BURST:
            heading = event["yaw_degrees"]
    return blind_geometry.profile(entry["config_path"], build, age_ms=age, heading=heading)


def _hold_mask(ids):
    import pyarrow as pa
    import pyarrow.compute as pc

    actors = pa.array(sorted(ids), pa.uint32())
    name = match_labels("field_name", [controls.HELD])

    def selected(batch):
        label = pc.or_kleene(name(batch), pc.equal(batch["compatible_checksum"], controls.CHECKSUM[controls.HELD]))
        return pc.and_kleene(pc.is_in(batch["actor_net_guid"], value_set=actors), label)

    return selected


class Motion:
    def __init__(self, source, roster, entries):
        self.roster, self.holds = roster, []
        self.by_actor, self.samples = defaultdict(list), defaultdict(list)
        pairs = set()
        for entry in filter(_eligible, entries):
            n = int(entry["values"]["StartNetMovementTime"] * 128)
            pairs.update((entry["actor_net_guid"], tick) for tick in (n - 1, n, n + SHIFT - 1, n + SHIFT) if is_u32(tick))
        if not pairs:
            return
        for i, row in source.fields(mask=_hold_mask({a for a, _ in pairs})):
            record = controls.hold(i, row, roster)
            self.holds.append(record)
            self.by_actor[row["actor_net_guid"]].append(record)
        for i, row in source.records("movement", (*Movement.INTS, *POSE), select=pair_selector(pairs)):
            require_u32_keys(i, row, "movement", "time_ms", "packet_id")
            self.samples[row["character_net_guid"], row["timestamp"]].append(dict(row, movement_row_ordinal=i))

    def _align(self, entry, tick, pose, profile):
        actor = entry["actor_net_guid"]
        pair = [[row for row in self.samples.get((actor, t), ()) if abs(row["time_ms"] - entry["time_ms"]) <= WINDOW]
                for t in (tick - 1, tick)]
        keys = [[row["movement_row_ordinal"] for row in seq] for seq in pair]
        result = dict(tick=tick, candidate_rows=keys, samples=None, view=None, difference_s=None)
        if any(len(seq) != 1 for seq in pair):
            return dict(result, status="ambiguous" if any(len(seq) > 1 for seq in pair) else "absent")
        a, b = (seq[0] for seq in pair)
        if (keys[0][0] >= keys[1][0] or a["time_ms"] > b["time_ms"] or a["packet_id"] > b["packet_id"]
                or not all(self.roster.actors.at(actor, point) for point in (a, b))
                or not finite_measurements(point[k] for point in (a, b) for k in POSE)):
            return dict(result, status="invalid_sample")
        result["samples"] = [a, b]
        view = blind_geometry.view(profile, entry["effects"]["location"], pose and pose["height_cm"], a, b)
        if view is None:
            return dict(result, status="unmodeled")
        return dict(result, view=view, difference_s=view["duration_s"] - entry["values"]["InitialDuration"], status="compared")

    def compare(self, entry, track, cue):
        if not _eligible(entry):
            return None
        at = dict(entry, physical_row_ordinal=entry["first_parent_ordinal"])
        pose = controls.height(self.by_actor[entry["actor_net_guid"]], at)
        model = _model(entry, track, cue, self.roster.build)
        n = int(entry["values"]["StartNetMovementTime"] * 128)
        return dict(pose=pose, aligned=self._align(entry, n, pose, model), shifted=self._align(entry, n + SHIFT, pose, model))
