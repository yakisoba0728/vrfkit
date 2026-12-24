"""Compare replay firing plays to point damage, movement, equipment and input.

Read a main export. Keep other location commands, unmatched damage, repeated
hits, unresolved input associations and negative controls. No attempt is
made to turn a press into a shot, or a stop into an inferred end time.
"""
from __future__ import annotations

from collections import Counter
from contextlib import closing
from itertools import groupby

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import (ndjson_files, report_hashes, run_report_cli, staged_output,
                       strict_json_loads, write_line)
import combat_actors as actors
import combat_stream as stream
import damage_calls as damage
import extract_input_actions as inputs
from extract_section_observations import FIELDS
import firing_context as context
from firing_geometry import Trajectories
from firing_motion import Motion
from input_releases import annotate
import location_effects as location
import reload_evidence as gear
from wire_bits import WireError, iter_selected, text_mask

INPUTS = (*stream.INPUTS, "movement.parquet")
SOURCES = (*stream.SOURCES, "extract_firing.py", "location_effects.py", "firing_geometry.py", "firing_motion.py",
           "firing_context.py", "reload_evidence.py", "extract_input_events.py", "extract_input_actions.py",
           "input_releases.py", "input_event.py")
OUTPUTS = ("history", "commands", "buttons", "damage", "points", "shots")
COUNTS = (
    *OUTPUTS, "rejected", "command_rows", "damage_rows", "location_plays", "location_stops", "other_plays",
    "input_calls", "input_state_errors", "button_edges", "body_edges", "points_with_candidates", "unique_direct",
    "ambiguous_direct",
    "zero_direction", "saturated_direction", "unique_intersecting", "airburst", "airburst_type_agrees",
    "damage_intersecting",
    "plus_2s_candidates", "plus_2s_matches", "other_shooter_candidates", "other_shooter_matches",
    "projectiles", "linked_projectiles", "multiple_hits", "with_damage", "with_airburst_damage",
    "body", "owner", "held", "all_reciprocal", "same_tick_state", "ammo_reported", "ammo_agrees",
    "ammo_omitted_then_zero", "burst_number", "burst_agrees", "movement_brackets", "near_previous",
    "plus_2s_samples", "near_plus_2s", "same_tick_press", "plus_2s_press", "previous_press",
)
STATE = ("PlayerState", "PlayerId", actors.SPAWN)


def _source(export, *, collect=()):
    names = pa.array([*STATE, gear.EQUIP, "Owner"])
    slots = pa.array([0, 2])

    def field(name):
        command = pc.match_substring_regex(name, r"^Replay(?:Play|Stop)ContinuousEffectAtLocation\.")
        return pc.or_kleene(command, pc.is_in(name, names))

    def mask(batch):
        group = text_mask(batch, "group_path", pc.equal, location.CNC)
        route = pc.and_(group, pc.is_in(batch.column("handle"), slots))
        keep = pc.or_kleene(route, text_mask(batch, "field_name", field))
        for g, n in ((gear.AMMO, gear.AMOUNT), (gear.MACHINE, gear.CURRENT)):
            matches = text_mask(batch, "group_path", pc.equal, g)
            named = text_mask(batch, "field_name", pc.equal, n)
            keep = pc.or_kleene(keep, pc.and_(matches, named))
        return pc.or_kleene(keep, stream.damage_mask(batch))

    for i, row in iter_selected(export / "fields.parquet", FIELDS, mask, collect=collect):
        name = row["field_name"] or ""
        if row["group_path"] == location.CNC or name.partition(".")[0] in location.ROUTES:
            yield "commands", i, row
        elif stream.selected(row):
            yield "damage", i, row
        elif name in STATE:
            if actors.relevant(row):
                yield "roster", i, row
        else:
            yield "equipment", i, row


def _near(sample):
    return bool(sample and sample["horizontal_cm"] <= 10 and 35 <= sample["height_cm"] <= 90)


class Firing:
    def __init__(self, roster, files):
        self.files, self.roster = files, roster
        args = roster.build, roster.declared, roster.registry, roster.actors
        self.damage, self.location = damage.Decoder(*args), location.Decoder(*args)
        self.equipment = gear.Equipment(self.location)
        self.buttons = context.Buttons()
        self.shots, self.points = [], []
        self.counts, self.reasons = Counter(dict.fromkeys(COUNTS, 0)), Counter()

    def emit(self, name, record):
        self.counts[name] += 1
        if record.get("status", "decoded") != "decoded":
            self.counts["rejected"] += 1
            self.reasons[record["status"]] += 1
        write_line(self.files[name], record)

    def _command(self, rows):
        i, first = rows[0]
        key = {**{k: first[k] for k in stream.COORDS}, "first_row_ordinal": i, "last_row_ordinal": rows[-1][0]}
        counts = self.counts
        counts["command_rows"] += len(rows)
        try:
            event, status = self.location.decode(rows), "decoded"
        except WireError as error:
            event, status = None, str(error)
        self.emit("commands", dict(key, status=status, event=event, windows=stream.windows(rows, {"status": status})))
        if not event:
            return
        if event["function"] == location.STOP:
            counts["location_stops"] += 1
            return
        counts["location_plays"] += 1
        if event["firing"]:
            self.shots.append({**key, **event})
        else:
            counts["other_plays"] += 1

    def _damage(self, rows):
        self.counts["damage_rows"] += len(rows)
        hit = stream.hit(rows, self.damage, self.roster)
        self.emit("damage", dict(hit, windows=stream.windows(rows, hit)))
        if hit["function"] == damage.POINT:
            self.points.append(hit)

    def read(self, export):
        pending = inputs.pending_rows()
        with closing(_source(export, collect=(pending,))) as selected:
            for key, block in groupby(selected, key=lambda item: item[0]):
                source = ((i, row) for _, i, row in block)
                if key == "commands":
                    for rows in location.grouped(source, self.roster.build):
                        self._command(rows)
                elif key == "damage":
                    for rows in damage.grouped(source):
                        self._damage(rows)
                else:
                    ledger = self.roster if key == "roster" else self.equipment
                    for i, row in source:
                        record = ledger.observe(i, row)
                        if record:
                            self.emit("history", record)
        # Reuse the complete input pair and release batch readers. Retain
        # rejected calls as well as every primary and secondary button edge.
        manifest = strict_json_loads((export / "manifest.json").read_bytes())
        errors = Counter()
        source = inputs.observations(export, manifest, Counter(), errors, collected=pending)
        with closing(source):
            for _, record in annotate(source, self.roster.build):
                self.counts["input_calls"] += 1
                edge = self.buttons.add(record, self.roster)
                if edge:
                    self.emit("buttons", edge)
                    self.counts["button_edges"] += edge["status"] == "decoded"
                    self.counts["body_edges"] += bool(edge.get("body"))
        self.counts["input_state_errors"] += sum(errors.values())
        self.reasons.update({"input_state_" + key: value for key, value in errors.items()})

    def _point(self, row):
        count = self.counts
        count["points_with_candidates"] += bool(row["candidates"])
        count["unique_direct"] += row["direct_count"] == 1
        count["ambiguous_direct"] += row["direct_count"] > 1
        count["zero_direction"] += row["zero_direction"]
        count["saturated_direction"] += row["saturated_direction"]
        count["damage_intersecting"] += row["damage_distance_cm"] is not None
        count["airburst"] += bool(row["airburst_count"])
        for q in row["candidates"]:
            if row["direct_count"] == 1 and q["origin_agrees"] and q["direction_indices"]:
                count["unique_intersecting"] += any(h["index"] in q["direction_indices"]
                                                    for h in q["impact_intersections"])
            if (air := q["airburst"]) and air["origin_agrees"]:
                count["airburst_type_agrees"] += air["damage_type_agrees"]
        for key in ("plus_2s", "other_shooter"):
            count[key + "_candidates"] += bool(row[key]["count"])
            count[key + "_matches"] += bool(row[key]["direct_matches"])
        self.emit("points", row)

    def _shot(self, row):
        count, bag = self.counts, row["equipment"]
        magazine, motion = bag["magazine"], row["motion"]
        arms = [bool(bag.get(k) and bag[k]["agrees"]) for k in ("held", "owner")]
        count["held"] += arms[0]
        count["owner"] += arms[1]
        count["body"] += bool(bag["body_agrees"])
        count["all_reciprocal"] += bool(bag["body_agrees"] and all(arms))
        count["same_tick_state"] += bool(bag["state_row_ordinals"])
        count["ammo_reported"] += row["firing"]["ammo_remaining"] is not None
        count["ammo_agrees"] += bool(magazine["reported_agrees"])
        count["ammo_omitted_then_zero"] += magazine["omitted_then_zero"]
        count["burst_number"] += row["firing"]["burst_shot_number"] is not None
        count["burst_agrees"] += bool(row["burst"]["number_agrees"])
        for p in row["projectiles"]:
            count["projectiles"] += 1
            count["linked_projectiles"] += bool(p["direct"])
            count["multiple_hits"] += len(p["direct"]) > 1
        count["with_airburst_damage"] += bool(row["airburst"])
        count["with_damage"] += bool(row["airburst"] or any(p["direct"] for p in row["projectiles"]))
        count["movement_brackets"] += bool(motion["previous"])
        count["near_previous"] += _near(motion["previous"])
        count["plus_2s_samples"] += bool(motion["plus_2s"])
        count["near_plus_2s"] += _near(motion["plus_2s"])
        if row["buttons"]:
            sides = row["buttons"].values()
            count["previous_press"] += any(b["previous"] and b["previous"]["pressed"] for b in sides)
            count["same_tick_press"] += any(p["pressed"] for b in sides for p in b["same_tick"])
            count["plus_2s_press"] += any(b["plus_2s_press_row_ordinals"] for b in sides)
        self.emit("shots", row)

    def compare(self, motion):
        trajectories = Trajectories(self.shots, self.roster.registry)
        for hit in self.points:
            self._point({**trajectories.point(hit), "motion": motion.point(hit)})
        bursts = context.Bursts()
        for shot in self.shots:
            posture = motion.shot(shot)
            equipment = context.equipment(shot, self.equipment, self.roster)
            buttons = self.buttons.context(shot, posture["previous"], equipment["body"])
            self._shot({**{key: shot[key] for key in (*stream.COORDS, "first_row_ordinal", "last_row_ordinal",
                                                      "position", "rotation", "movement_time", "firing")},
                        "motion": posture, "equipment": equipment, "buttons": buttons,
                        "burst": bursts.observe(shot), **trajectories.shot(shot)})


def write(export, stage):
    roster = stream.roster(export)
    with ndjson_files(stage, OUTPUTS) as files:
        data = Firing(roster, files)
        data.read(export)
        data.compare(Motion.read(export))
    return {"schema_version": 1, "replay_build": roster.build, "counts": data.counts,
            "rejection_reasons": data.reasons,
            **report_hashes(stage, SOURCES)}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".firing-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "firing", argv)


if __name__ == "__main__":
    raise SystemExit(main())
