"""Link explicit slow-field references at their original row and both clocks."""
from __future__ import annotations

from collections import defaultdict
import math

from .cellular_neighbors import square
from .effect_signals import SLOW
from .movement_evidence import Movement

DEBUFF = "Default__Debuff_Thorne_SlowField_C"


def _no_later(first, last):
    return first["packet_id"] <= last["packet_id"] and first["time_ms"] <= last["time_ms"]


def _bracket(movement, record, grid):
    event = record["event"]
    samples = movement.bracket(event["recipient_net_guid"], record)
    if not samples:
        return None

    def compare(sample):
        return dict(sample, clock_difference=sample["timestamp"] - event["movement_tick"],
                    speed_xy=math.hypot(sample["vel_x"], sample["vel_y"]),
                    square=square(grid["event"], sample) if grid else None)

    before, after = samples
    return dict(previous=compare(before), next=compare(after),
                landing_transition=before["vel_z"] < -100 and abs(after["vel_z"]) < 10)


class Activity:
    def __init__(self, streams):
        self.grids, self.debuffs = defaultdict(list), defaultdict(list)
        self.steps, self.pulses = defaultdict(list), defaultdict(list)
        self.patches = set()
        for name, rows in streams.items():
            for row in rows:
                if row["population"] != "fields":
                    continue
                actor = row["actor_net_guid"]
                if name == "grids":
                    self.grids[actor].append(row)
                if row["status"] != "decoded":
                    continue
                patch = row["event"]["patch_net_guid"] if name == "footsteps" else actor
                self.patches.add(patch)
                if name == "footsteps":
                    self.steps[patch, row["time_ms"]].append(row)
                elif name == "pulses":
                    self.pulses[patch, row["time_ms"]].append(row)

    def _grid(self, actor, ordinal, row):
        for candidate in reversed(self.grids.get(actor, ())):
            if candidate["first_row_ordinal"] >= ordinal:
                continue
            # A damaged replacement is a boundary, even when the previous grid decoded.
            if (candidate["status"] == "decoded" and candidate["last_row_ordinal"] < ordinal
                    and _no_later(candidate, row)):
                return candidate
            break
        return None

    def causers(self, windows, actors):
        for window in windows:
            if window["population"] != "fields" or not window["delta"]:
                continue
            row, ordinal = window["identity"], window["physical_row_ordinal"]
            for item in window["delta"]["changed_items"]:
                patch = item["context"]["causer_net_guid"]
                if patch not in self.patches:
                    continue
                target = row["actor_net_guid"]
                opener, recipient = actors.at(patch, row), actors.at(target, row)
                before = self._grid(patch, ordinal, row) if opener else None
                if (opener and opener["class_path"] == SLOW and recipient and item["definition_path"] == DEBUFF
                        and recipient["channel_index"] == row["channel_index"]):
                    self.debuffs[patch, target].append(dict(physical_row_ordinal=ordinal, packet_id=row["packet_id"],
                        time_ms=row["time_ms"], replication_id=item["replication_id"], object_net_guid=row["object_net_guid"]))
                yield dict(physical_row_ordinal=ordinal, identity=row, item=item,
                           patch_open_ordinal=opener and opener["physical_row_ordinal"],
                           target_open_ordinal=recipient and recipient["physical_row_ordinal"],
                           grid_row_ordinal=before and before["first_row_ordinal"])

    def _prior(self, patch, target, step):
        rows = []
        for evidence in reversed(self.debuffs.get((patch, target), ())):
            ordinal = evidence["physical_row_ordinal"]
            if ordinal >= step["first_row_ordinal"]:
                continue
            if not _no_later(evidence, step) or rows and rows[-1]["physical_row_ordinal"] != ordinal:
                break
            rows.append(evidence)
        return rows[::-1]

    def compare(self, source):
        for key, records in self.pulses.items():
            for pulse in records:
                pulse["footstep_row_ordinals"] = [r["first_row_ordinal"] for r in self.steps.get(key, ())]
        if not self.steps:
            return
        points = ((step["event"]["recipient_net_guid"], step["time_ms"]) for rows in self.steps.values() for step in rows)
        movement = Movement.read(source.root, queries=points)
        for key, records in self.steps.items():
            for step in records:
                event = step["event"]
                previous = self._grid(key[0], step["first_row_ordinal"], step)
                step.update(grid_row_ordinal=previous and previous["first_row_ordinal"],
                            same_time_pulses=[dict(physical_row_ordinal=p["first_row_ordinal"],
                                                  later_packet=p["packet_id"] > step["packet_id"],
                                                  flag=p["event"]["flag"]) for p in self.pulses.get(key, ())],
                            prior_debuffs=self._prior(key[0], event["recipient_net_guid"], step),
                            movement=_bracket(movement, step, previous))
