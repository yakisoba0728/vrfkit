"""Reconstruct force-manager observations, handle lifetimes and rope endpoints.

Requires a checkpoint export. This report separates predicted state from
RPC handles, checkpoint snapshots from the main timeline and movement
measurements from the stated duration of each module.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, ndjson_files, run_report_cli, staged_output, write_line
from domain_report import Report, source_files
from continuous_effects import Decoder
from effect_links import witness
from extract_continuous_effects import COLUMNS
from extract_gameplay_effects import INPUTS as GAS_INPUTS
import force_damage as damage
import force_modules as force
from force_motion import ForceMotion
from force_tracks import History
from movement_evidence import Actors, checkpoint_registries
from replication_schema import main_declarations, read_declarations, snapshot_index
from rope_evidence import Evidence
from wire_bits import WireError, character_deaths, iter_selected, load_net_guids, text_mask

INPUTS = (*GAS_INPUTS, "events.parquet", "movement.parquet")
STREAMS = ("observations", "handles", "ropes", "damage", "rope_evidence")
OUTPUTS = tuple(f"{name}.ndjson" for name in STREAMS)
COUNTS = ("parameter_rows", "snapshot_rows", "observations", "decoded", "rejected",
          "apply", "remove", "cleanup", "predicted", "cleanup_handles", "motion_pairs", "clock_crossings",
          "removed", "cleaned", "open", "ambiguous_handle", "orphan_remove", "orphan_cleanup",
          "damage_calls", "damage_windows", "rejected_damage", "damage_links", "death_links",
          "rope_cleared", "rope_interrupted", "rope_open", "rope_orphan_clear", "rope_witnesses",
          "rejected_rope_witnesses", "input_errors", "rope_linked_plays", "rope_linked_stops", "rope_linked_changes",
          "rope_linked_presses", "rope_linked_effects", "rope_linked_deletions")


def _source(export, stream):
    groups = pa.array([force.BASE, force.CNC])

    def mask(batch):
        return text_mask(batch, "group_path", pc.is_in, groups)

    columns = COLUMNS if stream == "fields" else [*COLUMNS, "checkpoint_index", "checkpoint_id"]
    return iter_selected(export / (stream + ".parquet"), columns, mask, probe_columns=["group_path"])


def _read(export, build, declared, guids, actors, history, motion, file, counts, reasons, labels):
    for stream in ("fields", "checkpoint_fields"):
        source = _source(export, stream)
        with closing(source):
            checkpoint = stream == "checkpoint_fields"
            if checkpoint:
                source = list(source)
                scopes = {snapshot_index(row, labels) for _, row in source}
                guids, actors = checkpoint_registries(export, scopes, labels=labels)
            for rows in force.grouped(source):
                index, first = rows[0]
                scope = first.get("checkpoint_index")
                counts["observations"] += 1
                counts["parameter_rows"] += len(rows)
                counts["snapshot_rows"] += len(rows) if checkpoint else 0
                measured = None
                try:
                    event = force.decode(rows, build, declared.get(scope), guids[scope], actors[scope])
                    status = "decoded"
                except WireError as error:
                    status, event = str(error), None
                    counts["rejected"] += 1
                    reasons[status] += 1
                history.observe(rows, event)
                if event is not None:
                    counts["decoded"] += 1
                    if not checkpoint:
                        counts[event["kind"]] += 1
                        if event["kind"] == "cleanup":
                            counts["cleanup_handles"] += len(event["records"])
                        else:
                            measured = motion.observation(first, event)
                            counts["motion_pairs"] += measured is not None
                            counts["clock_crossings"] += bool(measured and measured.get("clock_crossing"))
                            if event["kind"] == "predicted":
                                history.points[index]["motion"] = measured
                write_line(file, {"population": stream, "checkpoint_index": scope,
                                  "checkpoint_id": first.get("checkpoint_id"), "status": status,
                                  "identity": {k: first[k] for k in force.IDENTITY},
                                  "parameters": [witness(row, i, None) for i, row in rows], "event": event,
                                  "motion": measured})


def _handles(export, history, matches, counts):
    deaths = defaultdict(list)
    for i, time_ms, victim in character_deaths(export):
        if time_ms is not None:
            deaths[victim].append((time_ms, i))
    for handle in history.handles(counts):
        hits, nearby = [], []
        point = history.points.get(handle["apply_row_ordinal"])
        if point:
            if damage.wanted(point["event"]):
                hits = matches.at(point)
            nearby = [i for t, i in deaths[handle["actor_net_guid"]] if abs(t - point["time_ms"]) <= 50]
            counts["damage_links"] += len(hits)
            counts["death_links"] += len(nearby)
        yield {**handle, "damage_row_ordinals": hits, "death_event_ordinals": nearby}


def write(export, stage):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    history, evidence = History(), Evidence()
    labels = {}
    declared = read_declarations(export, manifest, force.PATHS, labels=labels)
    guids = load_net_guids(export, "path", "outer_net_guid")
    actors = Actors.read(export)
    main = main_declarations(manifest)

    with ndjson_files(stage, STREAMS) as files:
        report = Report(files, COUNTS)
        counts, reasons = report.counts, report.reasons
        _read(export, build, declared, {None: guids}, {None: actors}, history, ForceMotion.read(export),
              files["observations"], counts, reasons, labels)
        matches = damage.read(export, history.points.values(), build, main, guids, actors,
                              files["damage"], counts, reasons)
        for handle in _handles(export, history, matches, counts):
            write_line(files["handles"], handle)
        evidence.read(export, manifest, Decoder(build, main, guids, actors), history.points,
                      files["rope_evidence"], counts, reasons)
        for entry in history.ropes(counts):
            write_line(files["ropes"], evidence.link(entry, history.points, counts))
    return report.receipt(stage, source_files(__file__), build, rejection_keys=(
        "rejected", "rejected_damage", "rejected_rope_witnesses", "input_errors"))


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".force-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "force modules", argv, error_detail=True)


if __name__ == "__main__":
    raise SystemExit(main())
