"""Compare related slow-field observations without using timing as identity.

Every footstep supplies its own patch and recipient. A pulse is a separate
patch-level RPC, and a changed gameplay-effect item proves one observation,
not a duration. Leave uncertain or missing comparisons visible.
"""
from __future__ import annotations

from collections import defaultdict

import cellular_footsteps as steps
import cellular_grid as grid

DEBUFF = "Default__Debuff_Thorne_SlowField_C"


def _earlier(record, ordinal, row):
    return (record["last_row_ordinal"] < ordinal and record["packet_id"] <= row["packet_id"]
            and record["time_ms"] <= row["time_ms"])


class Activity:
    def __init__(self, reports):
        self.grids = defaultdict(list)
        self.steps = defaultdict(list)
        self.pulses = defaultdict(list)
        self.debuffs = defaultdict(list)
        self.patches = set()
        for name, rows in reports.items():
            for r in rows:
                if r["population"] != "fields":
                    continue
                if name == "grids":
                    # A later damaged update invalidates an earlier grid.
                    self.grids[r["actor_net_guid"]].append(r)
                if r["status"] != "decoded":
                    continue
                patch = r["event"]["patch_net_guid"] if name == "footsteps" else r["actor_net_guid"]
                self.patches.add(patch)
                if name == "footsteps":
                    self.steps[patch, r["time_ms"]].append(r)
                elif name == "pulses":
                    self.pulses[patch, r["time_ms"]].append(r)

    def _grid(self, patch, ordinal, row):
        for previous in reversed(self.grids.get(patch, ())):
            if previous["first_row_ordinal"] >= ordinal:
                continue
            if previous["status"] == "decoded" and _earlier(previous, ordinal, row):
                return previous
            break
        return None

    def effect(self, ordinal, row, item, actors):
        """Retain every direct causer reference, including non-slow effects."""
        patch, target = item["context"]["causer_net_guid"], row["actor_net_guid"]
        source = actors.at(patch, row)
        recipient = actors.at(target, row)
        before = self._grid(patch, ordinal, row) if source else None
        if (source and source["class_path"] == grid.THORNE and recipient
                and recipient["channel_index"] == row["channel_index"] and item["definition_path"] == DEBUFF):
            self.debuffs[patch, target].append({
                "physical_row_ordinal": ordinal, "packet_id": row["packet_id"], "time_ms": row["time_ms"],
                "replication_id": item["replication_id"], "object_net_guid": row["object_net_guid"],
            })
        return {"physical_row_ordinal": ordinal, "identity": row, "item": item,
                "patch_open_ordinal": source and source["physical_row_ordinal"],
                "target_open_ordinal": recipient and recipient["physical_row_ordinal"],
                "grid_row_ordinal": before and before["first_row_ordinal"]}

    def _prior(self, patch, recipient, r):
        seq = self.debuffs.get((patch, recipient), ())
        result = []
        for item in reversed(seq):
            i = item["physical_row_ordinal"]
            if i >= r["first_row_ordinal"]:
                continue
            if (item["packet_id"] > r["packet_id"] or item["time_ms"] > r["time_ms"]
                    or result and result[-1]["physical_row_ordinal"] != i):
                break
            result.append(item)
        return result[::-1]

    def compare(self, movement):
        for key, rows in self.pulses.items():
            for pulse in rows:
                pulse["footstep_row_ordinals"] = [r["first_row_ordinal"] for r in self.steps.get(key, ())]
        for key, rows in self.steps.items():
            for r in rows:
                i, event = r["first_row_ordinal"], r["event"]
                patch, recipient = event["patch_net_guid"], event["recipient_net_guid"]
                previous = self._grid(patch, i, r)
                r["grid_row_ordinal"] = previous and previous["first_row_ordinal"]
                r["same_time_pulses"] = [
                    {"physical_row_ordinal": pulse["first_row_ordinal"],
                     "later_packet": pulse["packet_id"] > r["packet_id"],
                     "flag": pulse["event"]["flag"]}
                    for pulse in self.pulses.get(key, ())
                ]
                r["prior_debuffs"] = self._prior(patch, recipient, r)
                r["movement"] = steps.compare(event, r, movement, previous and previous["event"])
