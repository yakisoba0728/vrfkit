"""Join main movement controls to explicit field writes and movement effect clocks.

Supply a trusted local movement_wire executable built with this checkout.
See docs/MOVEMENT_INPUTS.md for scope and clock offsets.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.parquet as pq

from atomic_io import sha256_file as sha, staged_output, strict_json_loads
from effect_links import witness, write_line
import movement_controls as controls
import movement_cues as cues
from movement_evidence import Actors
import movement_timeline as timeline
import movement_wire as wire
from replication_schema import main_declarations
from wire_bits import WireError, load_net_guids

INPUTS = ("manifest.json", "movement.parquet", "actors.parquet", "net_guids.parquet", "fields.parquet")
COMPANION = "movement_inputs.parquet"
OUTPUTS = (COMPANION, "writes.ndjson", "cues.ndjson", "markers.ndjson")
SOURCES = (
    "extract_movement_inputs.py", "movement_wire.py", "movement_controls.py", "movement_timeline.py",
    "movement_cues.py", "movement_cue_routes.py", "movement_evidence.py", "continuous_effects.py",
    "continuous_values.py", "inventory_slots.py", "replication_schema.py", "effect_links.py",
    "wire_bits.py", "atomic_io.py",
)
COUNTS = (
    "moves", "rejected_moves", "body_moves", "partial_moves", "optional_bytes", "variant_flags",
    "neutral_inputs", "vertical_inputs", "writes", "cues", "markers", "selected_fields",
    "rejected_calls", "rejected_fields", "matched_ticks", "slides", "slide_steps_20",
    "cues_at_markers", "markers_with_cues", "markers_with_previous", "stationary_markers",
)


def companion(replay, reader, export, manifest, file, route, actors, counts, errors):
    dictionaries = ["status", "character_net_guid", "actor_net_guid", "channel_index", "character_open_ordinal"]
    with pq.ParquetWriter(file, controls.SCHEMA, compression="zstd", compression_level=1,
                          use_dictionary=dictionaries) as writer:
        def visit(start, rows):
            writer.write_batch(controls.project(start, rows, route, actors, counts, errors))

        n, hashes = wire.read(replay, reader, export, manifest, visit)
    if n != counts["moves"]:
        raise WireError("movement_companion_length")
    return hashes


def record(kind, rows, build, declared, actors, decoder, track):
    i, row = rows[0]
    event = {"physical_row_ordinal": i, "windows": [witness(r, j, None) for j, r in rows]}
    try:
        if kind == "writes":
            value = timeline.field(row, build, declared, actors)
            result = dict(value=value, **track.bracket(row, value))
        else:
            cue = decoder.decode(rows)
            match = track.align(cue["actor_net_guid"], row["time_ms"], cue["movement_tick"], cue["offset_ticks"])
            result = dict(cue, alignment=match)
    except WireError as error:
        return dict(event, status=str(error), event=None)
    return dict(event, status="decoded", event=result)


def count_event(kind, item, counts, comparisons, cues_by_move, errors):
    counts[kind] += 1
    counts["selected_fields"] += len(item["windows"])
    if item["status"] != "decoded":
        errors[item["status"]] += 1
        counts["rejected_calls"] += 1
        counts["rejected_fields"] += len(item["windows"])
        return
    event = item["event"]
    if kind == "writes":
        comparisons[item["windows"][0]["field_name"]][event["comparison"]] += 1
        return
    match = event["alignment"]
    name = event["container_path"]
    comparisons[name][match["status"]] += 1
    counts["slides"] += event["is_slide"]
    if match["status"] == "matched":
        counts["matched_ticks"] += 1
        motion = match["motion"]
        if event["is_slide"]:
            counts["slide_steps_20"] += motion["posture_step"] == 20
        elif motion["current"]["variant1_flag"]:
            counts["cues_at_markers"] += 1
            comparisons[name]["flag_set"] += 1
            cues_by_move[motion["current"]["movement_row_ordinal"]].append(item["physical_row_ordinal"])


def write(replay, reader, export, stage):
    manifest = strict_json_loads((export / "manifest.json").read_text(encoding="utf-8"))
    build = manifest["replay_build"]
    declared = main_declarations(manifest)
    route = controls.Route.read(build, declared)
    actors = Actors.read(export)
    registry = load_net_guids(export, "path", "outer_net_guid")
    decoder = cues.Decoder(build, declared, registry, actors)
    file = stage / COMPANION
    counts, errors = Counter(dict.fromkeys(COUNTS, 0)), Counter()
    hashes = companion(replay, reader, export, manifest, file, route, actors, counts, errors)
    track = timeline.Timeline.read(file, export)
    comparisons, linked = defaultdict(Counter), defaultdict(list)
    with ((stage / "writes.ndjson").open("w", encoding="utf-8", newline="\n") as writes,
          (stage / "cues.ndjson").open("w", encoding="utf-8", newline="\n") as effects):
        for kind, rows in cues.selected(export, registry):
            item = record(kind, rows, build, declared, actors, decoder, track)
            count_event(kind, item, counts, comparisons, linked, errors)
            write_line(writes if kind == "writes" else effects, item)
    with (stage / "markers.ndjson").open("w", encoding="utf-8", newline="\n") as out:
        for actor, motion in track.markers():
            row = motion["current"]["movement_row_ordinal"]
            ids = linked.pop(row, [])
            write_line(out, dict(character_net_guid=actor, cue_field_ordinals=ids, **motion))
            counts["markers"] += 1
            counts["markers_with_cues"] += bool(ids)
            counts["markers_with_previous"] += motion["displacement_cm"] is not None
            counts["stationary_markers"] += motion["displacement_cm"] == 0
    if counts["markers"] != counts["variant_flags"] or linked:
        raise WireError("movement_marker_count")
    quality = manifest["quality"]
    return {
        "schema_version": 1, "replay_build": build, "reader_input_sha256": hashes,
        "counts": dict(counts), "rejection_reasons": dict(errors),
        "comparisons": {k: dict(v) for k, v in comparisons.items()},
        "content_blocks_lost": quality["content_blocks_lost"],
        "movement_counters": {k: quality["sink"][k] for k in wire.COUNTERS},
        "output_sha256": {k: sha(stage / k) for k in OUTPUTS},
        "source_sha256": {k: sha(Path(__file__).with_name(k)) for k in SOURCES},
        "scope": ("Main stream. Direction and speed flags do not identify physical keys. "
                  "A matching clock does not prove that a cast succeeded or caused a displacement."),
    }


def extract(replay: Path, reader: Path, export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(replay, reader, export, stage),
                         prefix=".movement-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--replay", type=Path, required=True)
    parser.add_argument("--reader", type=Path, required=True, help="trusted movement_wire executable to run")
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        receipt = extract(args.replay, args.reader, args.export_dir, args.out_dir)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as error:
        print(f"movement-inputs: {error}", file=sys.stderr)
        return 1
    for k in ("counts", "comparisons", "rejection_reasons"):
        print(json.dumps(receipt[k], sort_keys=True))
    return int(bool(receipt["rejection_reasons"] or receipt["content_blocks_lost"]
                    or receipt["movement_counters"]["movement_rpc_errors"]
                    or receipt["movement_counters"]["movement_component_errors"]))


if __name__ == "__main__":
    raise SystemExit(main())
