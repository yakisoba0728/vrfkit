"""Compare one-shot cues against independently observed recipients.

Include sources with zero entries, cues with zero targets and openings
with no cue. Never convert the absence of a command to a NonHit.
"""
from __future__ import annotations

from collections import defaultdict
import math

from blind_assets import CAUSERS, DECOY, GUIDE


def _target(entry, cue, rule):
    relation = entry["participants"]["relation"]
    result = dict(entry_index=entry["entry_index"], relation=relation, delay_ms=None,
                  movement_tick_difference=None, location_difference_cm=None)
    if cue:
        event = cue["event"]
        result["delay_ms"] = entry["time_ms"] - cue["time_ms"]
        if rule == DECOY:
            difference = entry["values"]["StartNetMovementTime"] - event["movement_time"]
            result["movement_tick_difference"] = int(difference * 128)
        else:
            location = entry["effects"]["location"]
            if location is not None:
                result["location_difference_cm"] = math.dist(location, event["location"])
    return result


def compare(tracks, cues, entries, *, valid=True):
    by_actor = defaultdict(list)
    for entry in entries:
        if entry["checkpoint_index"] is None:
            by_actor[entry["values"]["CausingActor"]].append(entry)
    for actor, track in tracks.items():
        rule = CAUSERS.get(track["class_path"])
        if rule not in (GUIDE, DECOY):
            continue
        complete = valid and track["status"] == "decoded"
        cue = cues.one(actor) if complete else None
        if cue and cue["event"]["source_open_ordinal"] != track["open_ordinal"]:
            cue = None
        confirmed = cue and cue["event"]["hit_confirm"]
        recipients = dict(enemy=0, ally=0, self=0, other=0)
        targets, rejected = [], []
        uncertain = False
        for entry in by_actor[actor]:
            source = entry["source"]
            if (not complete or entry["invalidated_at"] is not None or entry["config_path"] != rule.config[0]
                    or not source or source["causer_net_guid"] != actor or not entry["participants"]):
                rejected.append(entry["entry_index"])
                continue
            target = _target(entry, cue, rule)
            recipients[target["relation"] or "other"] += 1
            targets.append(target)
            # A control pawn is known to be outside the direct-body count.
            # An unidentified target could still have been a direct enemy.
            person = entry["participants"].get("target")
            if not target["relation"] and not (person and person.get("controlled_pawn")):
                uncertain = True
        agrees = None
        if confirmed is not None and not rejected and (recipients["enemy"] or not uncertain):
            agrees = confirmed == bool(recipients["enemy"])
        delta = None
        if cue and rule == GUIDE:
            delta = cue["time_ms"] - 1000 * cue["event"]["movement_time"]
        yield dict(actor_net_guid=actor, open_ordinal=track["open_ordinal"], config_path=rule.config[0],
                   cue_candidates=[r["first_row_ordinal"] for r in cues.by_source.get(actor, ())],
                   cue_row=cue and cue["first_row_ordinal"], hit_confirm=confirmed, demo_minus_clock_ms=delta,
                   recipients=recipients, entries=targets, excluded_entries=rejected, enemy_agrees=agrees)
