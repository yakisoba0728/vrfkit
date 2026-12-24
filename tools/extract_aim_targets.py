"""Read aim-target registrations and compare byte reuse to lifetimes.

Use one main export and optionally its own checkpoints. The output retains
the transmitted ID and original windows, including rejected candidates.
A different prediction is counted separately from a rejected decode.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from contextlib import ExitStack
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from aim_history import Snapshots, allocation_ticks, allocations, records
from aim_targets import COMPONENTS, Decoder, MEMBERS, SKELETAL, TARGET_NAMES, grouped
from atomic_io import sha256_file as sha, staged_output, strict_json_loads
from effect_links import write_line
from extract_section_observations import FIELDS
from inventory_slots import BUILDS
from movement_evidence import Actors, checkpoint_registries
from replication_schema import main_declarations, read_declarations
from wire_bits import iter_selected, load_net_guids, read_parquet, text

INPUTS = ("manifest.json", "fields.parquet", "actors.parquet", "net_guids.parquet")
CHECKPOINTS = ("checkpoint_fields.parquet", "checkpoint_actors.parquet", "checkpoint_net_guids.parquet",
               "checkpoint_export_groups.parquet", "checkpoint_export_fields.parquet")
OUTPUTS = ("registrations", "snapshots", "allocations", "ticks")
SOURCES = ("extract_aim_targets.py", "aim_history.py", "aim_targets.py", "atomic_io.py", "effect_links.py",
           "extract_section_observations.py", "inventory_slots.py", "movement_evidence.py",
           "replication_schema.py", "wire_bits.py")
COUNTS = (*OUTPUTS, "main_rows", "checkpoint_rows", "rejected", "missing", "skeletal", "points",
          "matches", "reordered", "reuses", "closed_before_reuse", "skipped", "without_skips_match",
          "arrival_mod_256_match", "linked_snapshots", "matching_snapshots", "multi_ticks",
          "matching_ticks", "permuted_ticks", "matching_tick_registrations", "different_ticks",
          "unresolved_ticks", "without_skips_ticks")
PROBE = ("group_path", "field_name", "compatible_checksum")


def _mask(batch):
    paths = pc.is_in(text(batch, "group_path"), pa.array(list(COMPONENTS)))
    field = pc.equal(text(batch, "field_name"), "TargetID")
    slot = pc.equal(batch.column("compatible_checksum"), MEMBERS[19][1])
    return pc.or_kleene(paths, pc.or_kleene(field, slot))


def _read(export, build, declared, registry, actors):
    pairs = iter_selected(export / "fields.parquet", FIELDS, _mask, probe_columns=PROBE)
    return list(records(Decoder(build, declared, registry, actors), grouped(pairs)))


def _saved(export, manifest):
    by_index = defaultdict(list)
    cols = ["checkpoint_index", "checkpoint_id", *FIELDS]
    for batch in grouped(iter_selected(export / "checkpoint_fields.parquet", cols, _mask, probe_columns=PROBE)):
        by_index[batch[0][1]["checkpoint_index"]].append(batch)
    # Include a component even if all its rows are missing. A repeated
    # checkpoint ID does not merge two checkpoint indices.
    refs = read_parquet(export / "checkpoint_net_guids.parquet", columns=["checkpoint_index"],
                        filters=[("path", "in", sorted(TARGET_NAMES))])
    scopes = set(by_index) | set(refs["checkpoint_index"].to_pylist())
    declared = read_declarations(export, manifest, COMPONENTS)
    registries, actors = checkpoint_registries(export, scopes)
    for i in sorted(scopes):
        schema = declared[i].members if i in declared else {}
        decoder = Decoder(manifest["replay_build"], schema, registries[i], actors[i], i)
        yield from records(decoder, by_index[i])


def write(export, stage, with_checkpoints):
    manifest = strict_json_loads((export / "manifest.json").read_bytes())
    build = manifest["replay_build"]
    if build not in BUILDS:
        raise ValueError("unvalidated build")
    actors = Actors.read(export)
    main = _read(export, build, main_declarations(manifest), load_net_guids(export, "path", "outer_net_guid"), actors)
    # Older exports contain only the attachment array. When the exporter
    # counted child rows, a lost child would otherwise look like that layout.
    quality = manifest.get("quality", {})
    sink = quality.get("sink", {}) if isinstance(quality, dict) else None
    if not isinstance(sink, dict):
        raise ValueError("aim_child_count")
    if "route_children_attach_children" in sink:
        total = sink["route_children_attach_children"]
        actual = sum(w["handle"] == 5 for r in main for w in r["windows"])
        if type(total) is not int or total != actual:
            raise ValueError("aim_child_count")
    counts = Counter(dict.fromkeys(COUNTS, 0))
    reasons = Counter()
    with ExitStack() as opened:
        files = {key: opened.enter_context((stage / (key + ".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for key in OUTPUTS}

        def emit(name, row):
            status = row.get("status", "decoded")
            if status != "decoded":
                counts["rejected"] += 1
                counts["missing"] += status == "aim_missing"
                reasons[status] += 1
            counts[name] += 1
            write_line(files[name], row)

        for row in main:
            counts["main_rows"] += len(row["windows"])
            if row["registration"]:
                counts["skeletal" if row["group_path"] == SKELETAL else "points"] += 1
            emit("registrations", row)
        for row in allocations(main, actors):
            counts["matches"] += row["agrees"]
            counts["reordered"] += row["arrival_index"] != row["comparison_index"]
            counts["skipped"] += len(row["skipped"])
            counts["without_skips_match"] += row["without_skips"] == row["target_id"]
            counts["arrival_mod_256_match"] += row["arrival_mod_256"] == row["target_id"]
            if prior := row["previous_use"]:
                counts["reuses"] += 1
                counts["closed_before_reuse"] += prior["closed_before"]
            emit("allocations", row)
        for tick in allocation_ticks(main, actors):
            size = len(tick["target_ids"])
            counts["multi_ticks"] += size > 1
            counts["without_skips_ticks"] += tick["without_skips_agrees"] is True
            if tick["agrees"]:
                counts["matching_ticks"] += 1
                counts["matching_tick_registrations"] += size
                counts["permuted_ticks"] += not tick["order_agrees"]
            else:
                counts["unresolved_ticks" if tick["agrees"] is None else "different_ticks"] += 1
            emit("ticks", tick)
        if with_checkpoints:
            join = Snapshots(main, actors)
            for row in _saved(export, manifest):
                counts["checkpoint_rows"] += len(row["windows"])
                comparison = join.compare(row)
                if comparison:
                    counts["linked_snapshots"] += 1
                    counts["matching_snapshots"] += (comparison["target_id_agrees"] and comparison["component_agrees"]
                                                     and comparison["in_lifetime"])
                emit("snapshots", dict(row, main=comparison))
    return {"schema_version": 1, "replay_build": build, "with_checkpoints": with_checkpoints, "counts": counts,
            "rejection_reasons": reasons, "source_sha256": {k: sha(Path(__file__).with_name(k)) for k in SOURCES},
            "output_sha256": {p.name: sha(p) for p in stage.glob("*.ndjson")}}


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints), prefix=".aim-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    parser.add_argument("--with-checkpoints", action="store_true")
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir, with_checkpoints=args.with_checkpoints)
    except (OSError, TypeError, KeyError, ValueError, pa.ArrowException) as error:
        print(f"aim-target input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(doc[key], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    sys.exit(main())
