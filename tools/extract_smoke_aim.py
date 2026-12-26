"""Trace observed Wraith and Mage smoke releases, flights and target locations.

The nested resource report keeps the cast, placement and counter windows.
Movement, placement, charge and timing fits are comparisons, never proof
that a target was known at release. Missing links and ties stay visible.
"""
from __future__ import annotations

from collections import Counter

from ability_resources import AMOUNT, TARGETING
from atomic_io import (ndjson_files, ndjson_reader, report_hashes, run_report_cli, sha256_file as sha, staged_output,
                       strict_json_loads, write_line)
from domain_report import source_files
import combat_stream
import extract_ability_resources as resources
import extract_input_actions as actions
from smoke_aim import Aim, ZONE_WINDOW
from smoke_fields import PAWNS, RELEASE
from smoke_flights import Flights, OPEN_DELAY, OPEN_TOLERANCE
from smoke_inputs import Edges, WINDOW
from smoke_links import AGAIN, CAST_LAG, SHIFT, SPEND_LAG, CastLinks, Machines
import smoke_steps
import smoke_stream

PENDING_LIMIT = 64 << 20  # Shared by smoke observations and controller inputs.
INPUTS = (*resources.INPUTS, "movement.parquet")
SOURCES = source_files(__file__)
OUTPUTS = ("observations", "steps", "inputs", "states", "controls", "releases", "aim",
           "projectiles", "zones", "paths", "shields")
COUNTS = (*OUTPUTS, "rejected", "resource_rejected", "controller_calls", "input_rejected", "snapshot_steps",
          "reversal_values", "paired", "spends", "unique_casts", "delayed_casts", "shifted_casts",
          "launches", "deployments", "null_owner_links", "matched_points", "matched_on_release",
          "final_point_matches", "spawn_only", "grid_matches", "flag_only_matches", "flight_samples",
          "zone_samples", "shield_calls", "dismiss_calls", "reactivations", "release_press",
          "shifted_release_press", "release_item", "reactivation_press", "shifted_reactivation_press")
WINDOWS = dict(shift=SHIFT, control=WINDOW, spend=SPEND_LAG, cast=CAST_LAG,
               zone=ZONE_WINDOW, open_delay=OPEN_DELAY, open_tolerance=OPEN_TOLERANCE)


def _load(root, name):
    return ndjson_reader(root, name, loads=strict_json_loads)


class Report:
    def __init__(self, handles):
        self.files = handles
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.reasons = Counter()

    def reject(self, key, count=1):
        self.reasons[key] += count
        self.counts["rejected"] += count

    def emit(self, name, row):
        if row.get("status", "decoded") != "decoded":
            self.reject(row["status"])
        self.counts[name] += 1
        write_line(self.files[name], row)

    def _controls(self, controls):
        for row in controls:
            self.emit("controls", row)
            state, obs, later = row["state"], row["observed"], row["shifted"]
            if state == RELEASE:
                self.counts["release_item"] += bool(obs["matching_item_presses"])
                self.counts["release_press"] += bool(obs["preceding_slot_presses"])
                self.counts["shifted_release_press"] += bool(later["preceding_slot_presses"])
            if state == AGAIN:
                self.counts["reactivations"] += 1
                self.counts["reactivation_press"] += bool(obs["preceding_slot_presses"])
                self.counts["shifted_reactivation_press"] += bool(later["preceding_slot_presses"])

    def _trajectory(self, flights, machines):
        for p in flights.projectiles.values():
            self.emit("projectiles", p)
        for zone in flights.zones.values():
            self.emit("zones", zone)
            self.counts["null_owner_links"] += zone["pairing"] == "null_owner_timing"
            self.counts["shield_calls"] += len(zone["shield_rows"])
            self.counts["dismiss_calls"] += len(zone["dismiss_rows"])
        for path in flights.paths():
            self.emit("paths", path)
            self.counts["flight_samples"] += path.get("before_stop") is True
            self.counts["zone_samples"] += "drop_cm" in path
        for comparison in flights.shields(machines.reactivations):
            self.emit("shields", comparison)

    def _compare(self, release, aim):
        self.emit("releases", release)
        self.counts["paired"] += release["paired"]
        self.counts["spends"] += release["spend_row_ordinal"] is not None
        self.counts["unique_casts"] += release["cast_index"] is not None
        self.counts["delayed_casts"] += bool(release["cast_lag_ms"])
        self.counts["shifted_casts"] += bool(release["shifted_casts"])
        self.counts["launches"] += release["projectile_net_guid"] is not None
        self.counts["deployments"] += release["zone_net_guid"] is not None
        self.emit("aim", aim)
        self.counts["matched_points"] += aim["first_match_parent"] is not None
        self.counts["matched_on_release"] += aim["first_match_lag_ms"] == 0
        self.counts["final_point_matches"] += aim["final_point_matches"]
        if point := aim["target"]:
            self.counts["spawn_only"] += point["source"] == "zone_spawn"
            self.counts["grid_matches"] += point["matches"]
            self.counts["flag_only_matches"] += point["flag_only_matches"]

    def run(self, export, root, saved):
        # Resource decoding mutates its own roster. Keep a separate one for smoke evidence.
        roster = combat_stream.roster(export)
        pawns = {a for a, r in roster.actors.opens.items() if r["class_path"] in PAWNS.values()}
        cap = max(1, PENDING_LIMIT // 2) if pawns else PENDING_LIMIT
        smoke = smoke_stream.pending_rows(roster, cap)
        inputs = actions.pending_rows(limit_bytes=cap) if pawns else None
        collect = (smoke, inputs) if inputs is not None else (smoke,)
        nested = resources.extract(export, root, with_checkpoints=saved, collect=collect)
        self.counts["resource_rejected"] = nested["counts"]["rejected"]
        for reason, n in nested["rejection_reasons"].items():
            self.reject("resources."+reason, n)
        if roster.build != nested["replay_build"]:
            raise ValueError("inconsistent report build")
        items = {a for a, r in roster.actors.opens.items() if r["class_path"] in PAWNS}
        spawns = smoke_stream.spawns(export, roster.actors)
        rows = list(smoke_stream.observed(export, roster, pending=smoke))
        for row in rows:
            self.emit("observations", row)
        with _load(root, "resources") as source:
            main = [r for r in source
                    if r["actor_net_guid"] in items and r["field_name"] in (AMOUNT, TARGETING)]
        with _load(root, "snapshots") as snapshots:
            for pop in (main, snapshots):
                for row in smoke_steps.report(roster.build, pop):
                    self.emit("steps", row)
                    self.counts["snapshot_steps"] += row["checkpoint_index"] is not None
                    self.counts["reversal_values"] += bool(row["coordinate"] and row["coordinate"]["direct_error"])

        manifest = strict_json_loads((export / "manifest.json").read_bytes())
        edges = Edges.read(export, manifest, pawns, collected=inputs)
        self.counts["controller_calls"] = edges.calls
        for reason, n in edges.rejected.items():
            self.reject("input."+reason, n)
            self.counts["input_rejected"] += n
        for row in edges.rows:
            self.emit("inputs", row)
        # Never fill a gap in a damaged history with an older value.
        if self.reasons:
            return roster.build

        with _load(root, "owners") as source:
            owners = (r for r in source if r["actor_net_guid"] in items)
            machines = Machines(roster.actors, rows, owners, main)
        for state in machines.states:
            self.emit("states", state)
        if self.reasons:
            return roster.build
        self._controls(edges.compare(machines.states))
        flights = Flights(roster.actors, spawns, rows)
        with _load(root, "casts") as source, _load(root, "placements") as placements:
            casts = CastLinks(source, placements, machines.releases)
        if machines.releases:
            points = ((r["character_net_guid"], r["time_ms"] + delta)
                      for r in machines.releases if r["character_net_guid"] for delta in (0, SHIFT))
            aim = Aim(machines, flights, casts, smoke_stream.Samples.read(export, queries=points))
            for row in flights.launches(machines.releases):
                release = dict(row, **casts.compare(row))
                self._compare(release, aim.compare(release))
        self._trajectory(flights, machines)
        return roster.build


def write(export, stage, saved):
    root = stage / "resources"
    with ndjson_files(stage, OUTPUTS) as handles:
        report = Report(handles)
        build = report.run(export, root, saved)
    return {"schema_version": 1, "replay_build": build, "with_checkpoints": saved,
            "counts": report.counts, "rejection_reasons": report.reasons, "windows_ms": WINDOWS,
            **report_hashes(stage, SOURCES),
            "resource_receipt_sha256": sha(root / "receipt.json")}


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (resources.CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints), prefix=".smoke-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "smoke", argv, checkpoints=True)


if __name__ == "__main__":
    raise SystemExit(main())
