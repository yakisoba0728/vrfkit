"""Compare transmitted aim-target IDs against actor lifetimes and snapshots.

Never predict an ID for a missing registration. NetGUIDs identify the
target and its actor. The one-byte registration can be used again later.
"""
from __future__ import annotations

from collections import Counter

from aim_targets import COORDS, COMPONENTS
from effect_links import witness
from wire_bits import WireError


def records(decoder, batches):
    """Require one registration per target component under a unique actor."""
    batches = list(batches)
    actors = Counter(rows[0][1]["actor_net_guid"] for rows in batches)
    components = Counter(rows[0][1]["object_net_guid"] for rows in batches)
    for rows in batches:
        i, row = rows[0]
        a, obj = row["actor_net_guid"], row["object_net_guid"]
        item = {k: row[k] for k in COORDS}
        item.update(checkpoint_index=row.get("checkpoint_index"), checkpoint_id=row.get("checkpoint_id"),
                    first_row_ordinal=i, last_row_ordinal=rows[-1][0])
        try:
            registration = decoder.decode(rows)
            if actors[a] != 1 or components[obj] != 1:
                raise WireError("aim_duplicate")
        except WireError as error:
            yield dict(item, status=str(error), registration=None,
                       windows=[witness(field, j, None) for j, field in rows])
            continue
        windows = [{"physical_row_ordinal": j, "handle": field["handle"], "field_name": field["field_name"],
                    "compatible_checksum": field["compatible_checksum"], "bit_count": field["bit_count"],
                    "raw_bits_hex": field["raw_bits"].hex()} for j, field in rows]
        yield dict(item, registration=registration, status="decoded", windows=windows)
    # Catch a lost whole group even if no field in it could be selected.
    for obj, (path, actor) in decoder.registry.items():
        if path in COMPONENTS.values() and obj not in components:
            yield {"status": "aim_missing", "checkpoint_index": decoder.scope, "object_net_guid": obj,
                   "component_path": path, "actor_net_guid": actor, "registration": None, "windows": []}


def _retirement(old, new, actors):
    if old is None:
        return None
    actor = old["actor_net_guid"]
    end = actors.closes.get(actor)
    earlier = bool(end and end["channel_index"] == old["channel_index"]
                   and old["time_ms"] <= end["time_ms"] <= new["time_ms"]
                   and old["packet_id"] <= end["packet_id"] < new["packet_id"])
    return {"actor_net_guid": actor, "first_row_ordinal": old["first_row_ordinal"],
            "target_id": old["registration"]["target_id"], "closed_before": earlier,
            "close_ordinal": end and end["physical_row_ordinal"], "close_ms": end and end["time_ms"],
            "close_packet_id": end and end["packet_id"]}


def allocations(main, actors):
    """Try a circular scan of 0..254. Advance from the last actual value.

    Opening NetGUID order can differ from packet order within a tick.
    Skips use only earlier close packets. Missing or rejected registrations
    disable the comparison for this replay.
    """
    if any(x["status"] != "decoded" for x in main):
        return
    occupied = {}
    last = -1
    ordered = sorted(enumerate(main), key=lambda pair: (pair[1]["time_ms"], pair[1]["actor_net_guid"]))
    for rank, (arrival, row) in enumerate(ordered):
        code = row["registration"]["target_id"]
        skipped = []
        for step in range(1, 256):
            proposed = (last + step) % 255
            old = _retirement(occupied.get(proposed), row, actors)
            if not old or old["closed_before"]:
                break
            skipped.append(old)
        else:
            proposed = None
        yield {"first_row_ordinal": row["first_row_ordinal"], "actor_net_guid": row["actor_net_guid"],
               "target_id": code, "arrival_index": arrival, "comparison_index": rank,
               "previous_use": _retirement(occupied.get(code), row, actors), "skipped": skipped,
               "predicted": proposed, "agrees": code == proposed, "without_skips": (last + 1) % 255,
               "arrival_mod_256": arrival % 256}
        last = code
        occupied[code] = row


class Snapshots:
    """Look up the main actor and target component before testing the ID."""
    def __init__(self, main, actors):
        self.actors = actors
        self.targets = {(x["actor_net_guid"], x["object_net_guid"]): x
                        for x in main if x["status"] == "decoded"}

    def compare(self, snapshot):
        if snapshot["status"] != "decoded":
            return None
        a = snapshot["actor_net_guid"]
        origin = self.targets.get((a, snapshot["object_net_guid"]))
        if not origin:
            return None
        # Packet numbers and channel indices are local to each population.
        end = self.actors.closes.get(a)
        moment = snapshot["time_ms"]
        old, new = origin["registration"], snapshot["registration"]
        return {"first_row_ordinal": origin["first_row_ordinal"],
                "in_lifetime": origin["time_ms"] <= moment and (not end or end["time_ms"] >= moment),
                "target_id_agrees": old["target_id"] == new["target_id"],
                "component_agrees": origin["group_path"] == snapshot["group_path"]
                and all(new[k] == old[k] for k in ("actor_class", "component_path", "parent_net_guid",
                                                   "parent_path", "point_net_guid", "should_be_attached"))}
