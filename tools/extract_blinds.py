"""Extract active blind lifetimes, source cues and independent duration checks.

One main-stream entry can survive several array positions. Checkpoints
stay in separate histories. Missing clocks or targets never synthesize
a hit, and empirical estimates never replace a recorded duration.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import ExitStack
import json
from pathlib import Path
import sys

import pyarrow as pa

from ability_bindings import Rounds
from ability_stream import Stream
from ability_views import Casts
from atomic_io import sha256_file as sha, staged_output, strict_json_loads
from blind_assets import CONFIGS
import blind_bursts
import blind_casts
from blind_cues import Cues
from blind_effects import Effects
from blind_history import comparison
import blind_motion
import blind_populations
from blind_sources import Sources
import blind_targets
import combat_stream
from effect_links import write_line
from effect_participants import Participants
import extract_ability_outcomes as outcomes
from inventory_slots import BUILDS
from phase_clocks import Timeline
from resource_respawns import BodySignals
import team_state
from wire_bits import WireError, read_parquet

INPUTS = (*outcomes.INPUTS, "movement.parquet")
CHECKPOINTS = ("checkpoint_fields.parquet", "checkpoint_actors.parquet", "checkpoint_net_guids.parquet",
               "checkpoint_export_groups.parquet", "checkpoint_export_fields.parquet")
SOURCES = (*outcomes.SOURCES, "extract_blinds.py", "blind_assets.py", "blind_manager.py",
           "blind_history.py", "blind_populations.py", "blind_effects.py", "blind_cues.py", "blind_bursts.py",
           "blind_sources.py", "blind_targets.py", "blind_casts.py", "blind_geometry.py", "blind_motion.py",
           "team_history.py", "effect_participants.py", "resource_history.py", "resource_respawns.py",
           "location_effects.py", "movement_effects.py", "movement_timeline.py", "movement_controls.py", "movement_wire.py",
           "ability_resources.py", "charge_fields.py", "smoke_geometry.py", "smoke_fields.py", "firing_motion.py",
           "extract_input_actions.py", "extract_input_events.py", "input_event.py", "input_releases.py")
OUTPUTS = ("rounds", "phases", "clocks", "inventory", "teams", "references", "updates", "statistics", "amounts",
           "respawns", "ultimates", "source_references", "tracks", "cues", "bursts", "effects", "holds",
           "writes", "entries", "snapshot_writes", "snapshots")
COUNTS = (*OUTPUTS, "rejected", "manager_rows", "snapshot_rows", "cue_rows", "effect_rows", "cast_rows",
          "played", "stopped", "moved", "open_ended", "sourced", "enemy", "ally", "self", "other",
          "compared_views", "shifted_views", "matched_statistics", "same_causer", "earlier_control",
          "later_control", "team_agreements", "cue_agreements", "cue_disagreements", "matching_snapshots",
          "cleared_causers")


class Report:
    def __init__(self, files):
        self.files = files
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.reasons = Counter()

    def reject(self, reason):
        self.counts["rejected"] += 1
        self.reasons[reason] += 1

    def emit(self, name, row):
        if row.get("status", "decoded") != "decoded":
            self.reject(row["status"])
        self.counts[name] += 1
        write_line(self.files[name], row)

    def _context(self, export, stream):
        events = read_parquet(export / "events.parquet", columns=outcomes.EVENTS).to_pylist()
        starts = Rounds(events).starts
        for start in starts:
            self.emit("rounds", start)
        for name, row in stream.records(export):
            self.emit(name, row)
        timeline = None
        if all(r["status"] == "decoded" for r in stream.phase_rows):
            try:
                timeline = Timeline(stream.phase_rows, starts)
            except WireError as exc:
                self.reject(str(exc))
        signals = BodySignals(stream.roster)
        for name, row in signals.records(export, events):
            self.emit(name, row)
        casts = Casts(stream)
        for rows in stream.updates():
            self.counts["cast_rows"] += len(rows)
            self.emit("updates", casts.read(rows)[0])
        stats = blind_casts.Statistics(casts.changes)
        for row in stats.changes:
            self.emit("statistics", row)
        for row in stats.writes:
            self.emit("amounts", row)
        return timeline, signals, stats

    def _sources(self, export, stream, entries):
        roster = stream.roster
        sources = Sources.read(export, roster, stream.slots)
        for row in sources.references:
            self.emit("source_references", row)
        for row in sources.tracks.values():
            self.emit("tracks", row)
        effects = Effects.read(export, roster, entries)
        cues = Cues.read(export, roster)
        for name, field, calls in (("effects", "effect_rows", effects.calls), ("cues", "cue_rows", cues.calls)):
            for row in calls:
                self.counts[field] += len(row["windows"])
                self.emit(name, row)
        return sources, effects, cues

    def _summary(self, entry):
        counts = self.counts
        effect, people, stat = entry["effects"], entry["participants"], entry["statistic"]
        counts["played"] += effect["play_row"] is not None
        counts["stopped"] += effect["stop_row"] is not None
        counts["moved"] += entry["moves"] > 0
        counts["open_ended"] += entry["end"] is None and entry["invalidated_at"] is None
        counts["sourced"] += entry["source"] is not None
        counts[(people and people["relation"]) or "other"] += 1
        counts["matched_statistics"] += stat["write_index"] is not None
        counts["same_causer"] += stat["basis"] == "same_causer"
        counts["team_agreements"] += stat.get("team_agrees") is True
        counts["earlier_control"] += stat.get("earlier_control") is not None
        counts["later_control"] += stat.get("later_control") is not None
        if motion := entry["motion"]:
            counts["compared_views"] += motion["aligned"]["view"] is not None
            counts["shifted_views"] += motion["shifted"]["view"] is not None
        self.emit("entries", entry)

    def _main(self, export, stream):
        timeline, signals, stats = self._context(export, stream)
        main = blind_populations.main_stream(export, stream.roster)
        for write in main.writes:
            self.counts["manager_rows"] += len(write["windows"])
            self.emit("writes", write)
        sources, effects, cues = self._sources(export, stream, main.entries)
        for entry in main.entries:
            rule = CONFIGS.get(entry["config_path"])
            i = entry["first_parent_ordinal"]
            source = sources.connect(entry, rule) if rule else None
            phase = timeline and timeline.at(i, entry["time_ms"], entry["packet_id"])
            entry.update(phase=phase, source=source, effects=effects.connect(entry, rule),
                         participants=blind_targets.compare(stream.people, entry, source),
                         departure=blind_targets.departure(entry, signals))
        motion = blind_motion.Motion.read(export, stream.roster, main.entries)
        for hold in motion.holds:
            self.emit("holds", hold)
        valid = not self.reasons and all(e["status"] == "decoded" for e in main.entries)
        matches = blind_casts.associate(main.entries, stats, valid=valid)
        for entry, statistic in zip(main.entries, matches, strict=True):
            actor = entry["values"]["CausingActor"]
            track = sources.tracks.get(actor)
            evidence = motion.compare(entry, track=track, cue=cues.one(actor)) if valid else None
            entry.update(statistic=statistic, motion=evidence)
            self._summary(entry)
        for row in blind_bursts.compare(sources.tracks, cues, main.entries, valid=valid):
            self.counts["cue_agreements"] += row["enemy_agrees"] is True
            self.counts["cue_disagreements"] += row["enemy_agrees"] is False
            self.emit("bursts", row)
        return main.entries, valid

    def run(self, export, saved):
        roster = combat_stream.roster(export)
        if roster.build not in BUILDS:
            raise ValueError("unvalidated build")
        people = Participants(roster, team_state.Decoder(roster.build, roster.declared, roster.registry, roster.actors))
        entries, valid = self._main(export, Stream(roster, people=people))
        if saved:
            manifest = strict_json_loads((export / "manifest.json").read_bytes())
            snapshots = blind_populations.checkpoints(export, manifest)
            for write in snapshots.writes:
                self.counts["snapshot_rows"] += len(write["windows"])
                self.emit("snapshot_writes", write)
            for entry in snapshots.entries:
                complete = valid and entry["status"] == "decoded" and entry["invalidated_at"] is None
                link = comparison(entry, entries) if complete else None
                if link:
                    self.counts["matching_snapshots"] += 1
                    self.counts["cleared_causers"] += link["causer_cleared"]
                self.emit("snapshots", dict(entry, main=link))
        return roster.build


def write(export, stage, saved):
    with ExitStack() as opened:
        files = {k: opened.enter_context((stage / (k+".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for k in OUTPUTS}
        report = Report(files)
        build = report.run(export, saved)
    return {"schema_version": 1, "replay_build": build, "with_checkpoints": saved,
            "counts": report.counts, "rejection_reasons": report.reasons,
            "movement_shift_ticks": blind_motion.SHIFT, "movement_window_ms": blind_motion.WINDOW,
            "phase_tolerance_ms": blind_casts.LAG, "statistic_window_ms": blind_casts.WINDOW,
            "source_sha256": {k: sha(Path(__file__).with_name(k)) for k in SOURCES},
            "output_sha256": {p.name: sha(p) for p in stage.glob("*.ndjson")}}


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints), prefix=".blinds-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    parser.add_argument("--with-checkpoints", action="store_true")
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir, with_checkpoints=args.with_checkpoints)
    except (OSError, TypeError, ValueError, KeyError, pa.ArrowException) as error:
        print(f"blind input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(doc[key], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    sys.exit(main())
