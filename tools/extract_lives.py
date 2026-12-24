"""Compare body resets, revivals and temporary deaths with full damage calls.

One report per export. Main-stream calls are ordered by physical row.
Events retain their own ordinals and checkpoints are compared independently.
Rejected evidence is reported and makes this command exit nonzero.
"""
from __future__ import annotations

from collections import Counter
import sys

from atomic_io import (ndjson_files, report_hashes, run_report_cli, staged_output,
                       strict_json_loads, write_line)
import combat_stream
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
from wire_bits import PendingRows, read_parquet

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

    def _damage(self, export, roster, index, temporary, links, events, pending):
        counts = self.counts
        for hit in life_damage.read(export, roster, index, temporary, pending=pending):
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

    def _scan(self, export, stream, *collect):
        """Find report times, body writes and life calls while collecting later evidence."""
        signals = BodySignals(stream.roster)
        inventory = PendingRows(signals.life_mask())
        reports = PendingRows(life_reports.time_mask(stream.roster.build))
        for record in stream.references(export, inventory, reports, *collect):
            self.emit("references", record)
        calls = list(stream.calls())
        writes = [signals.observe(i, row) for i, row in inventory]
        return calls, writes, {row["time_ms"] for _, row in reports}

    def run(self, export, saved):
        roster = combat_stream.roster(export)
        if roster.build not in BUILDS:
            raise ValueError("unvalidated build")
        events = life_events.Events(read_parquet(export / "events.parquet", columns=EVENTS).to_pylist())
        for row in events.records:
            self.emit("events", row)
        stream = Stream(roster)
        # Save candidate rows now. Decode only once reference and report evidence is complete.
        pending = life_damage.pending_rows()
        calls, inventory, discovered = self._scan(export, stream, pending)
        resets = [r for r in calls if r["function"] == RESET]
        times = {TIME(r) for r in calls if r["function"] == RAISE}
        temporary = [r for r in calls if (r["function"] or "").startswith(OLD)]
        index = Index(resets, inventory, invalid_from=stream.invalid_from)
        for row in inventory:
            if row["status"] == "decoded":
                life = index.compare(row["actor_net_guid"], ROW(row), TIME(row), PACKET(row), row["value"])
                row.update(reset_count=life["reset_count"], preceding_reset=life["preceding_reset"],
                           reset_agrees=life["reset_agrees"])
                self.counts["inventory_reset_matches"] += row["reset_agrees"] is True
            self.emit("inventory", row)
        reports = list(life_reports.read(export, roster, times, discovered=discovered))
        for row in reports:
            self.emit("reports", row)
        links = Links(calls, inventory, reports, index, events)
        self._damage(export, roster, index, temporary, links, events, pending)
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
    with ndjson_files(stage, OUTPUTS) as files:
        report = Report(files)
        build = report.run(export, saved)
    return {"schema_version": 1, "replay_build": build, "with_checkpoints": saved,
            "counts": report.counts, "rejection_reasons": report.reasons,
            "movement_before_ms": life_motion.BEFORE, "movement_after_ms": life_motion.AFTER,
            "yaw_tolerance_degrees": YAW_TOLERANCE, "control_shift_ms": life_events.SHIFT_MS,
            "revival_ultimate_window_ms": life_events.ULTIMATE_LAG_MS,
            "temporary_ultimate_window_ms": life_events.TEMP_ULTIMATE_WINDOW_MS,
            "temporary_death_window_ms": life_events.TEMP_DEATH_WINDOW_MS,
            **report_hashes(stage, SOURCES)}


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints), prefix=".lives-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "life", argv, checkpoints=True)


if __name__ == "__main__":
    sys.exit(main())
