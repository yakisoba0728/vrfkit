"""Compare body resets, revivals and temporary deaths with full damage calls.

One report per export. Main-stream calls are ordered by physical row.
Events retain their own ordinals and checkpoints are compared independently.
Rejected evidence is reported and makes this command exit nonzero.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import ExitStack
import json
from pathlib import Path
import sys

import pyarrow as pa

from atomic_io import sha256_file as sha, staged_output, strict_json_loads
import combat_stream
from effect_links import write_line
from inventory_slots import BUILDS
from life_calls import RAISE, RESET
import life_damage
import life_events
from life_history import PACKET, ROW, TIME, Index
from life_links import Links
import life_motion
import life_reports
import life_snapshots
from life_stream import Stream
from resource_respawns import BodySignals
from temporary_deaths import OLD
from wire_bits import read_parquet

INPUTS = (*combat_stream.INPUTS, "events.parquet", "movement.parquet")
CHECKPOINTS = ("checkpoint_fields.parquet", "checkpoint_actors.parquet", "checkpoint_net_guids.parquet",
               "checkpoint_export_groups.parquet", "checkpoint_export_fields.parquet")
SOURCES = (*combat_stream.SOURCES, "extract_lives.py", "life_calls.py", "life_history.py", "life_events.py",
           "life_links.py", "life_damage.py", "life_motion.py", "life_reports.py", "life_snapshots.py",
           "life_stream.py", "temporary_deaths.py", "temporary_sections.py", "temporary_signatures.py",
           "resource_history.py", "resource_respawns.py", "team_state.py", "armor_wire.py", "ability_bindings.py",
           "extract_kill_ledger.py", "kill_state.py", "recovered_rpcs.py", "reload_evidence.py",
           "rpc_signatures.py", "state_rpc_signatures.py")
EVENTS = ["group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
          "payload_seconds", "raw_payload"]
OUTPUTS = ("events", "references", "inventory", "reports", "calls", "damage", "episodes", "snapshots")
COUNTS = (*OUTPUTS, "rejected", "call_rows", "damage_rows", "resets", "reset_writes", "following_movement",
          "yaw_matches", "revivals", "self_revivals", "revival_reports", "revival_ultimates", "revival_kills",
          "temporary", "temporary_ultimates", "temporary_deaths_nearby", "full_damage", "partial_damage",
          "follow_ups", "inventory_reset_matches", "damage_reset_matches", "damage_inventory_matches",
          "damage_round_matches", "snapshot_reset_matches", "snapshot_inventory_matches")
YAW_TOLERANCE = .01


class Report:
    def __init__(self, files):
        self.files = files
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.reasons = Counter()

    def emit(self, name, row):
        if row.get("status", "decoded") != "decoded":
            self.counts["rejected"] += 1
            self.reasons[row["status"]] += 1
        self.counts[name] += 1
        write_line(self.files[name], row)

    def _calls(self, calls, motion):
        counts = self.counts
        for row in calls:
            counts["call_rows"] += len(row["windows"])
            if row["function"] == RESET:
                counts["resets"] += 1
                counts["reset_writes"] += bool(row["inventory_rows"])
                row["movement"] = motion.compare(row)
                if following := row["movement"]["following"]:
                    counts["following_movement"] += 1
                    counts["yaw_matches"] += following["yaw_error_degrees"] <= YAW_TOLERANCE
            elif row["function"] == RAISE:
                evidence = row["events"]
                counts["revivals"] += 1
                counts["self_revivals"] += row["self_revive"]
                counts["revival_reports"] += bool(row["report_rows"])
                counts["revival_ultimates"] += bool(evidence["ultimate_rows"])
                counts["revival_kills"] += evidence["caster_kills_agree"] and evidence["target_kills_agree"]
            elif row["function"]:
                counts["temporary"] += 1
                counts["temporary_ultimates"] += bool(row["events"]["ultimate_rows"])
                counts["temporary_deaths_nearby"] += bool(row["events"]["death_rows"])
            self.emit("calls", row)

    def _damage(self, export, roster, index, temporary, links, events):
        counts = self.counts
        for hit in life_damage.read(export, roster, index, temporary):
            counts["damage_rows"] += len(hit["row_ordinals"])
            if hit["status"] == "decoded":
                links.match(hit)
                life = hit["life"]
                same = hit["respawn_number"] == hit["victim_respawn_number"]
                context = events.at(TIME(hit))
                hit.update(numbers_agree=same, round_context=context)
                counts["damage_reset_matches"] += same and life["reset_agrees"] is True
                counts["damage_inventory_matches"] += same and life["inventory_agrees"] is True
                counts["damage_round_matches"] += same and context["round"] == hit["respawn_number"]
                counts["full_damage"] += len(hit["temporary_full_rows"])
                counts["partial_damage"] += len(hit["temporary_partial_rows"])
            self.emit("damage", hit)

    def run(self, export, saved):
        roster = combat_stream.roster(export)
        if roster.build not in BUILDS:
            raise ValueError("unvalidated build")
        events = life_events.Events(read_parquet(export / "events.parquet", columns=EVENTS).to_pylist())
        for row in events.records:
            self.emit("events", row)
        stream = Stream(roster)
        for row in stream.references(export):
            self.emit("references", row)
        calls = list(stream.calls())
        resets = [r for r in calls if r["function"] == RESET]
        times = {TIME(r) for r in calls if r["function"] == RAISE}
        temporary = [r for r in calls if (r["function"] or "").startswith(OLD)]
        inventory = [r for _, r in BodySignals(roster).records(export, [])]
        index = Index(resets, inventory, invalid_from=stream.invalid_from)
        for row in inventory:
            if row["status"] == "decoded":
                life = index.compare(row["actor_net_guid"], ROW(row), TIME(row), PACKET(row), row["value"])
                row.update(reset_count=life["reset_count"], preceding_reset=life["preceding_reset"],
                           reset_agrees=life["reset_agrees"])
                self.counts["inventory_reset_matches"] += row["reset_agrees"] is True
            self.emit("inventory", row)
        reports = list(life_reports.read(export, roster, times))
        for row in reports:
            self.emit("reports", row)
        links = Links(calls, inventory, reports, index, events)
        self._damage(export, roster, index, temporary, links, events)
        self._calls(calls, life_motion.Motion.read(export, resets))
        for episode in links.episodes():
            self.counts["follow_ups"] += episode["follow_up_ms"] is not None
            self.emit("episodes", episode)
        if saved:
            manifest = strict_json_loads((export / "manifest.json").read_bytes())
            for row in life_snapshots.read(export, manifest, roster, index):
                if link := row["main"]:
                    self.counts["snapshot_reset_matches"] += link["reset_agrees"] is True
                    self.counts["snapshot_inventory_matches"] += link["inventory_agrees"] is True
                self.emit("snapshots", row)
        return roster.build


def write(export, stage, saved):
    with ExitStack() as opened:
        files = {k: opened.enter_context((stage / (k+".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for k in OUTPUTS}
        report = Report(files)
        build = report.run(export, saved)
    return {"schema_version": 1, "replay_build": build, "with_checkpoints": saved,
            "counts": report.counts, "rejection_reasons": report.reasons,
            "movement_before_ms": life_motion.BEFORE, "movement_after_ms": life_motion.AFTER,
            "yaw_tolerance_degrees": YAW_TOLERANCE, "control_shift_ms": life_events.SHIFT_MS,
            "revival_ultimate_window_ms": life_events.ULTIMATE_LAG_MS,
            "temporary_ultimate_window_ms": life_events.TEMP_ULTIMATE_WINDOW_MS,
            "temporary_death_window_ms": life_events.TEMP_DEATH_WINDOW_MS,
            "source_sha256": {k: sha(Path(__file__).with_name(k)) for k in SOURCES},
            "output_sha256": {p.name: sha(p) for p in stage.glob("*.ndjson")}}


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints), prefix=".lives-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    parser.add_argument("--with-checkpoints", action="store_true")
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir, with_checkpoints=args.with_checkpoints)
    except (OSError, TypeError, ValueError, KeyError, pa.ArrowException) as error:
        print(f"life input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(doc[key], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    sys.exit(main())
