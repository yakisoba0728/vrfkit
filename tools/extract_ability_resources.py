"""Compare observed ability counters to slot histories, casts, clocks and snapshots.

Write one report for a single export. Shifted and unmatched observations remain
in the report. Malformed inputs and unexplained snapshot differences exit
nonzero. The measured mixed round boundary retains both comparison results.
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
from ability_resources import AMOUNT
from ability_stream import Stream
from ability_views import Casts
from atomic_io import sha256_file as sha, staged_output, strict_json_loads
import combat_stream
from effect_links import write_line
import extract_ability_outcomes as outcomes
from extract_kill_ledger import DEATH_NAME, MAX_REPLICATION_LAG_MS
from inventory_slots import BUILDS
from phase_clocks import Timeline
from phase_samples import ELAPSED, WORLD
from resource_boundaries import annotate
from resource_forms import Limits
from resource_history import History, ORDER
from resource_intervals import Amounts, cooldowns
from resource_links import Context
from resource_respawns import Signals
import resource_stream
from resource_timing import Spending, WINDOW_MS
from wire_bits import WireError, read_parquet

INPUTS = outcomes.INPUTS
CHECKPOINTS = resource_stream.CHECKPOINTS
SOURCES = (*outcomes.SOURCES, "charge_fields.py", "combat_scores.py", "ability_resources.py",
           "resource_history.py", "resource_intervals.py", "resource_links.py", "resource_stream.py",
           "resource_timing.py", "resource_forms.py", "resource_respawns.py", "resource_boundaries.py",
           "extract_ability_resources.py")
OUTPUTS = ("resources", "snapshots", "missing", "owners", "scores", "deaths", "rounds", "references",
           "inventory", "phases", "clocks", "updates", "casts", "placements", "comparisons", "spending", "cooldowns",
           "respawns", "ultimates", "smoke_limits", "post_death")
COUNTS = (*OUTPUTS, "rejected", "cast_rows", "matching_snapshots", "prior_matching_snapshots",
          "amounts", "differences", "bound_decreases", "observed_cast", "phase_cast", "buy_end_cast",
          "shifted_observed_cast", "shifted_phase_cast", "shifted_buy_end_cast",
          "signature_rows", "signature_with_score", "signature_with_death", "shifted_signature_with_score",
          "shifted_signature_with_death", "cooldown_gains", "shifted_cooldown_gains", "rewrites",
          "world_samples", "matching_world_samples", "boundary_snapshots", "forms_with_limit",
          "forms_with_death", "restorations", "restorations_with_life", "restorations_with_ultimate")


def _gain(rows):
    return bool(rows and len(rows) == 1 and rows[0]["difference"] == 1)


def placements(previous, update, frames):
    """Keep the first frame, each location rewrite and any array shrink.

    Casts can first report the caster's location, then write a target
    elsewhere. Compare the physical leaf ordinals, so an equal-value
    rewrite survives while unrelated effect patches leave no new point.
    """
    for frame in frames:
        index, values = frame["cast_index"], frame["values"]
        locations = values["effect_locations"]
        origin = values["source_rows"]["cast_location"]
        key = origin, tuple(q["row_ordinal"] for q in locations)
        prior, parent = previous.get(index, (None, None))
        if key == prior:
            continue
        previous[index] = key, frame["parent_row_ordinal"]
        yield dict(cast_index=index, parent_row_ordinal=frame["parent_row_ordinal"], previous_placement_parent=parent,
                   time_ms=update["time_ms"], packet_id=update["packet_id"], cast_location_row=origin,
                   cast_location=values["cast_location"], effect_locations=locations)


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

    def _casts(self, context):
        stream = context.stream
        timeline, game = None, None
        if all(x["status"] == "decoded" for x in stream.phase_rows):
            try:
                timeline = Timeline(stream.phase_rows, context.rounds.starts)
                game = stream.phase_rows[0]["actor_net_guid"]
            except WireError as exc:
                self.reject(str(exc))
        reader = Casts(stream)
        previous = {}
        for batch in stream.updates():
            item, frames = reader.read(batch)
            self.counts["cast_rows"] += len(batch)
            self.emit("updates", item)
            for record in placements(previous, item, frames):
                self.emit("placements", record)
        casts = list(reader.summaries(timeline, game))
        for cast in casts:
            context.cast(cast)
            # Only the cast identity, placement and clocks are needed.
            values = {k: v for k, v in cast["values"].items() if k not in ("player", "effects")}
            self.emit("casts", dict(cast, values=values))
        return casts, game

    def _links(self, context, history, amounts, timing):
        rows = {ORDER(r): r for r in history.rows}
        for link in context.compare(history, amounts):
            row = rows[link["resource_row_ordinal"]]
            self.emit("comparisons", link)
            if row["field_name"] == AMOUNT:
                self.counts["amounts"] += 1
                self.counts["differences"] += row["difference"] is not None
            if sig := link["signature"]:
                self.counts["signature_rows"] += 1
                for p in ("", "shifted_"):
                    self.counts[p+"signature_with_score"] += bool(sig[p+"score_rows"])
                    self.counts[p+"signature_with_death"] += any(e["owner_agrees"] for e in sig[p+"deaths"])
            if item := timing.compare(row, link):
                self.emit("spending", item)
                self.counts["bound_decreases"] += item["eligible"]
                for p in ("", "shifted_"):
                    self.counts[p+"observed_cast"] += bool(link[p+"casts"])
                    self.counts[p+"phase_cast"] += bool(item[p+"reported_phase"])
                    self.counts[p+"buy_end_cast"] += bool(item[p+"buy_end"])

    def _forms(self, context, history, export, events):
        signals = Signals(context.stream.roster)
        for key, record in signals.records(export, events):
            self.emit(key, record)
        limits = Limits(context, history, signals)
        for change in limits.changes:
            self.emit("smoke_limits", change)
        for form in limits.forms:
            self.emit("post_death", form)
            self.counts["forms_with_limit"] += form["limit_row"] is not None
            self.counts["forms_with_death"] += len(form["death_events"]) == 1
            if data := form["restore_signals"]:
                self.counts["restorations"] += 1
                self.counts["restorations_with_life"] += data["advanced"] is True
                self.counts["restorations_with_ultimate"] += bool(data["ultimate_rows"])
        return limits

    def run(self, export, saved):
        roster = combat_stream.roster(export)
        if roster.build not in BUILDS:
            raise ValueError("unvalidated build")
        events = read_parquet(export / "events.parquet", columns=outcomes.EVENTS).to_pylist()
        stream = Stream(roster)
        context = Context(stream, Rounds(events))
        for start in context.rounds.starts:
            self.emit("rounds", start)
        for i, event in enumerate(events):
            if event["group"] == "characterDeath" or event["payload_name"] == DEATH_NAME:
                self.emit("deaths", context.death(i, event))
        for name, record in stream.records(export):
            self.emit(name, record)
        casts, game = self._casts(context)
        history = History(resource_stream.main(export, roster, context, self.emit), roster.actors)
        for row in history.rows:
            self.emit("resources", row)
        limits = self._forms(context, history, export, events)
        samples = stream.samples.by_field
        amounts = Amounts(history)
        self._links(context, history, amounts, Spending(casts, samples.get((game, ELAPSED), ())))
        for span in cooldowns(history, amounts, samples.get((game, WORLD), ())):
            self.emit("cooldowns", span)
            self.counts["rewrites"] += span["reason"] == "rewrite"
            self.counts["world_samples"] += span["world"]["equal"] is not None
            self.counts["matching_world_samples"] += span["world"]["equal"] is True
            self.counts["cooldown_gains"] += _gain(span["end_amounts"])
            self.counts["shifted_cooldown_gains"] += _gain(span["shifted_amounts"])
        if saved:
            manifest = strict_json_loads((export / "manifest.json").read_bytes())
            for snapshots, missing in resource_stream.snapshots(export, manifest, history):
                for row in annotate(snapshots, context, history, limits):
                    self.counts["boundary_snapshots"] += "boundary" in row
                    if main := row["main"]:
                        self.counts["matching_snapshots"] += main["through_equal"] is True
                        self.counts["prior_matching_snapshots"] += main["prior_equal"] is True
                    self.emit("snapshots", row)
                for row in missing:
                    self.emit("missing", row)
        return roster.build


def write(export, stage, saved):
    with ExitStack() as opened:
        files = {k: opened.enter_context((stage / (k+".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for k in OUTPUTS}
        report = Report(files)
        build = report.run(export, saved)
    return {"schema_version": 1, "replay_build": build, "with_checkpoints": saved,
            "counts": report.counts, "rejection_reasons": report.reasons,
            "timing_window_ms": WINDOW_MS, "death_window_ms": MAX_REPLICATION_LAG_MS,
            "source_sha256": {k: sha(Path(__file__).with_name(k)) for k in SOURCES},
            "output_sha256": {p.name: sha(p) for p in stage.glob("*.ndjson")}}


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints), prefix=".resources-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    parser.add_argument("--with-checkpoints", action="store_true")
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir, with_checkpoints=args.with_checkpoints)
    except (OSError, TypeError, ValueError, KeyError, pa.ArrowException) as error:
        print(f"ability resource input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(doc[key], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    sys.exit(main())
