"""Recover cellular patch grids, movement pulses and slow-field footsteps.

Use a checkpoint export. Only main-stream calls have a measured layout.
Patch links require explicit actor references. See docs/CELLULAR_PATCHES.md.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import closing
import json
from pathlib import Path
import sys

import pyarrow as pa

from atomic_io import sha256_file as sha, staged_output, write_line
from cellular_activity import Activity
import cellular_footsteps as steps
import cellular_grid as grid
from cellular_neighbors import analyze
import cellular_stream as stream
from effect_links import witness
import extract_gameplay_effects as gas
from extract_patch_effects import effects
from inventory_slots import BUILDS
from movement_evidence import Actors, Movement
from replication_schema import main_declarations
from wire_bits import WireError, load_net_guids, read_parquet

INPUTS = (*gas.INPUTS, "movement.parquet")
SOURCES = (
    "extract_cellular_patches.py", "cellular_grid.py", "cellular_neighbors.py", "cellular_footsteps.py",
    "cellular_stream.py", "cellular_activity.py", "continuous_effects.py", "continuous_values.py",
    "movement_evidence.py", "inventory_slots.py", "effect_links.py", "extract_patch_effects.py",
    "extract_gameplay_effects.py", "gameplay_effects.py", "check_checksum_types.py",
    "replication_schema.py", "wire_bits.py", "atomic_io.py",
)
CALLS = ("grids", "pulses", "footsteps")
OUTPUTS = (*CALLS, "causers")
COUNTS = (
    *OUTPUTS, "selected_rows", "rejected", "rejected_rows", "effect_rejections", "valid_grids",
    "nodes", "plane_checks", "plane_matches", "edge_points", "true_pulses", "true_with_steps",
    "empty_with_steps", "pawn_footsteps", "with_prior_grid", "with_prior_debuff", "with_true_pulse",
    "bracketed", "next_tick_equal", "landing_transition", "with_geometry", "near_state_3",
)
ACTORS = ["event", "actor_net_guid", "channel_index", "time_ms", "packet_id", "class_path",
          "spawn_x", "spawn_y", "spawn_z", "spawn_yaw"]


def _decode(kind, rows, build, declared, actors, registry):
    row = rows[0][1]
    if kind == "grids":
        q = grid.decode(rows, build, declared, actors)
        return {**q, **analyze(q)}
    if kind == "pulses":
        flag = steps.pulse(row, build, declared, actors)
        return {"flag": flag, "patch_open_ordinal": actors.at(row["actor_net_guid"], row)["physical_row_ordinal"]}
    event = steps.footstep(rows, build, declared, actors, registry)
    return {**event, "patch_open_ordinal": actors.at(event["patch_net_guid"], row)["physical_row_ordinal"],
            "recipient_open_ordinal": actors.at(event["recipient_net_guid"], row)["physical_row_ordinal"]}


def _record(population, kind, rows, build, declared, actors, registry):
    first, row = rows[0]
    base = {"first_row_ordinal": first, "last_row_ordinal": rows[-1][0], "population": population,
            "checkpoint_index": row.get("checkpoint_index"), "checkpoint_id": row.get("checkpoint_id"),
            **{k: row[k] for k in grid.COORD}, "windows": [witness(r, i, None) for i, r in rows]}
    try:
        if population != "fields":
            raise WireError("unvalidated_checkpoint_route")
        event = _decode(kind, rows, build, declared, actors, registry)
    except WireError as exc:
        return dict(base, status=str(exc), event=None)
    return dict(base, status="decoded", event=event)


def _count(kind, r, counts, states, errors):
    counts[kind] += 1
    counts["selected_rows"] += len(r["windows"])
    if r["status"] != "decoded":
        counts["rejected"] += 1
        counts["rejected_rows"] += len(r["windows"])
        errors[r["status"]] += 1
        return
    event = r["event"]
    if kind == "grids":
        counts["valid_grids"] += event["patch_is_valid"]
        for point in event["nodes"] or ():
            counts["nodes"] += 1
            states[str(point["status"])] += 1
            counts["edge_points"] += point["edge_point"]
        for comparison in event["plane_checks"] or ():
            counts["plane_checks"] += 1
            counts["plane_matches"] += comparison["within_tolerance"]
    elif kind == "pulses":
        present = event["flag"] is True
        counts["true_pulses"] += present
        counts["true_with_steps" if present else "empty_with_steps"] += bool(r["footstep_row_ordinals"])
    else:
        counts["pawn_footsteps"] += not event["is_character"]
        counts["with_prior_grid"] += r["grid_row_ordinal"] is not None
        counts["with_prior_debuff"] += bool(r["prior_debuffs"])
        counts["with_true_pulse"] += any(p["flag"] is True for p in r["same_time_pulses"])
        if view := r["movement"]:
            counts["bracketed"] += 1
            counts["next_tick_equal"] += view["next"]["clock_difference"] == 0
            counts["landing_transition"] += view["landing_transition"]
            if square := view["previous"]["square"]:
                counts["with_geometry"] += 1
                counts["near_state_3"] += square["has_state_3"]


def write(export, stage):
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    build = manifest["replay_build"]
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    declared = main_declarations(manifest)
    registry = load_net_guids(export, "path", "outer_net_guid")
    actors = Actors(read_parquet(export / "actors.parquet", columns=ACTORS).to_pylist())
    targets = {None: {n for n, (path, _) in registry.items() if path == steps.FOOT}}
    reports = {k: [] for k in CALLS}
    for population, ids in (("fields", targets), ("checkpoint_fields", stream.checkpoints(export))):
        for kind, rows in stream.groups(export, population, ids):
            reports[kind].append(_record(population, kind, rows, build, declared, actors, registry))
    activity = Activity(reports)
    counts = Counter(dict.fromkeys(COUNTS, 0))
    states, errors = Counter(), Counter()
    source, nested = None, {}
    with (stage / "causers.ndjson").open("w", encoding="utf-8", newline="\n") as output:
        if activity.patches:
            folder = stage / "effects"
            receipt = gas.extract(export, folder)
            source = sha(folder / "receipt.json")
            nested = receipt["rejection_reasons"]
            counts["effect_rejections"] = receipt["counts"]["rejected"]
            with closing(effects(folder, activity.patches)) as records:
                for i, _, row, item in records:
                    write_line(output, activity.effect(i, row, item, actors))
                    counts["causers"] += 1
    activity.compare(Movement.read(export) if activity.steps else None)
    for kind, records in reports.items():
        with (stage / (kind + ".ndjson")).open("w", encoding="utf-8", newline="\n") as output:
            for r in records:
                _count(kind, r, counts, states, errors)
                write_line(output, r)
    return {
        "schema_version": 1, "replay_build": build, "counts": dict(counts),
        "node_states": dict(states), "rejection_reasons": dict(errors), "effect_rejection_reasons": nested,
        "effect_receipt_sha256": source,
        "output_sha256": {k + ".ndjson": sha(stage / (k + ".ndjson")) for k in OUTPUTS},
        "source_sha256": {k: sha(Path(__file__).with_name(k)) for k in SOURCES},
        "scope": ("Explicit main-stream patch references. A pulse may correspond to multiple footsteps. "
                  "A prior effect write and nearby grid nodes alone do not establish active slow or player credit."),
    }


def extract(export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".cellular-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        receipt = extract(args.export_dir, args.out_dir)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as error:
        print(f"cellular-patches: {error}", file=sys.stderr)
        return 1
    for key in ("counts", "node_states", "rejection_reasons", "effect_rejection_reasons"):
        print(json.dumps(receipt[key], sort_keys=True))
    return int(bool(receipt["counts"]["rejected"] or receipt["counts"]["effect_rejections"]))


if __name__ == "__main__":
    raise SystemExit(main())
