"""Reconstruct force-manager observations, handle lifetimes and rope endpoints.

Requires a checkpoint export. This report separates predicted state from
RPC handles, checkpoint snapshots from the main timeline and movement
measurements from the stated duration of each module.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import sha256_file as sha, staged_output
from continuous_effects import Decoder
from effect_links import witness, write_line
from extract_continuous_effects import COLUMNS
from extract_gameplay_effects import INPUTS as GAS_INPUTS
import force_damage as damage
import force_modules as force
from force_motion import ForceMotion
from force_tracks import History
from movement_evidence import Actors
from replication_schema import main_declarations, read_declarations
from rope_evidence import Evidence
from wire_bits import WireError, iter_selected, load_net_guids, read_parquet, text

INPUTS = (*GAS_INPUTS, "events.parquet", "movement.parquet")
OUTPUTS = ("observations.ndjson", "handles.ndjson", "ropes.ndjson", "damage.ndjson", "rope_evidence.ndjson")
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
        return pc.is_in(text(batch, "group_path"), groups)

    columns = COLUMNS if stream == "fields" else [*COLUMNS, "checkpoint_index", "checkpoint_id"]
    return iter_selected(export / (stream + ".parquet"), columns, mask, probe_columns=["group_path"])


def _registries(export, snapshots):
    """Only open registries with force snapshots. Keep global actor ordinals."""
    scopes = {row["checkpoint_index"] for _, row in snapshots}
    guids = {i: {} for i in scopes}
    if not scopes:
        return {}, {}

    def mask(batch):
        return pc.is_in(batch.column("checkpoint_index"), pa.array(sorted(scopes)))

    def selected(name, columns):
        return iter_selected(export / ("checkpoint_" + name + ".parquet"), ["checkpoint_index", *columns],
                             mask, probe_columns=["checkpoint_index"])

    for _, row in selected("net_guids", ["net_guid", "path", "outer_net_guid"]):
        registry = guids[row["checkpoint_index"]]
        if row["net_guid"] in registry:
            raise ValueError("Checkpoint NetGUID repeated in one registry")
        registry[row["net_guid"]] = row["path"], row["outer_net_guid"]
    rows = {i: [] for i in scopes}
    cols = ["actor_net_guid", "class_path", "time_ms", "packet_id", "channel_index", "event"]
    for pair in selected("actors", cols):
        rows[pair[1]["checkpoint_index"]].append(pair)
    actors = {}
    for i, entries in rows.items():
        actors[i] = Actors(r for _, r in entries)
        for opening in actors[i].opens.values():
            opening["physical_row_ordinal"] = entries[opening["physical_row_ordinal"]][0]
    return guids, actors


def _read(export, build, declared, guids, actors, history, motion, file, counts, reasons):
    for stream in ("fields", "checkpoint_fields"):
        source = _source(export, stream)
        checkpoint = stream == "checkpoint_fields"
        if checkpoint:
            source = list(source)
            guids, actors = _registries(export, source)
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
    events = read_parquet(export / "events.parquet", columns=["group", "time1", "word1"])
    for i, event in enumerate(events.to_pylist()):
        if event["group"] == "characterDeath" and event["time1"] is not None:
            deaths[event["word1"]].append((event["time1"], i))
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
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    build = manifest["replay_build"]
    counts, reasons = Counter(dict.fromkeys(COUNTS, 0)), Counter()
    history, evidence = History(), Evidence()
    declared = read_declarations(export, manifest, force.PATHS)
    guids = load_net_guids(export, "path", "outer_net_guid")
    actors = Actors.read(export)
    main = main_declarations(manifest)

    def output(name):
        return (stage / (name + ".ndjson")).open("w", encoding="utf-8", newline="\n")

    with output("observations") as file:
        _read(export, build, declared, {None: guids}, {None: actors}, history, ForceMotion.read(export),
              file, counts, reasons)
    with output("damage") as file:
        matches = damage.read(export, history.points.values(), build, main, guids, actors, file, counts, reasons)
    with output("handles") as file:
        for handle in _handles(export, history, matches, counts):
            write_line(file, handle)
    with output("rope_evidence") as file:
        evidence.read(export, manifest, Decoder(build, main, guids, actors), history.points, file, counts, reasons)
    with output("ropes") as file:
        for entry in history.ropes(counts):
            write_line(file, evidence.link(entry, history.points, counts))
    return {"schema_version": 1, "replay_build": build, "counts": counts, "rejection_reasons": reasons,
            "output_sha256": {name: sha(stage / name) for name in OUTPUTS},
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in (
                "extract_force_modules.py", "force_modules.py", "force_tracks.py", "force_damage.py",
                "force_motion.py", "rope_evidence.py", "levitation_force.py", "movement_evidence.py",
                "extract_continuous_effects.py", "continuous_effects.py", "continuous_values.py",
                "continuous_tracks.py", "extract_gameplay_effects.py", "gameplay_effects.py", "hold_interactions.py",
                "extract_input_actions.py", "extract_input_events.py", "input_event.py", "inventory_slots.py",
                "effect_links.py", "replication_schema.py", "wire_bits.py", "atomic_io.py")}}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".force-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    args = parser.parse_args(argv)
    try:
        result = extract(args.export_dir, args.out_dir)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as error:
        print(f"force modules: {error}", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(result[key], sort_keys=True))
    return int(bool(result["rejection_reasons"]))


if __name__ == "__main__":
    raise SystemExit(main())
