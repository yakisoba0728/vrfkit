"""Read aim-target registrations and compare byte reuse to lifetimes.

Use one main export and optionally its own checkpoints. The output retains
the transmitted ID and original windows, including rejected candidates.
A different prediction is counted separately from a rejected decode.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing
import sys

import pyarrow as pa
import pyarrow.compute as pc

from aim_history import Snapshots, allocation_ticks, allocations, records
from aim_targets import COMPONENTS, Decoder, MEMBERS, SKELETAL, TARGET_NAMES, grouped
from atomic_io import ndjson_files, run_report_cli, staged_output, strict_json_loads
from domain_report import CHECKPOINTS, Report, source_files
from extract_section_observations import FIELDS
from inventory_slots import BUILDS
from movement_evidence import Actors, snapshot_evidence
from replication_schema import main_declarations
from wire_bits import checkpoint_coordinate, iter_selected, load_net_guids, read_parquet, text_mask

INPUTS = ("manifest.json", "fields.parquet", "actors.parquet", "net_guids.parquet")
OUTPUTS = ("registrations", "snapshots", "allocations", "ticks")
SOURCES = source_files(__file__)
COUNTS = (*OUTPUTS, "main_rows", "checkpoint_rows", "rejected", "missing", "skeletal", "points",
          "matches", "reordered", "reuses", "closed_before_reuse", "skipped", "without_skips_match",
          "arrival_mod_256_match", "linked_snapshots", "matching_snapshots", "multi_ticks",
          "matching_ticks", "permuted_ticks", "matching_tick_registrations", "different_ticks",
          "unresolved_ticks", "without_skips_ticks")
PROBE = ("group_path", "field_name", "compatible_checksum")
_COMPONENT_PATHS = pa.array(list(COMPONENTS))


def _mask(batch):
    paths = text_mask(batch, "group_path", pc.is_in, _COMPONENT_PATHS)
    field = text_mask(batch, "field_name", pc.equal, "TargetID")
    slot = pc.equal(batch.column("compatible_checksum"), MEMBERS[19][1])
    return pc.or_kleene(paths, pc.or_kleene(field, slot))


def _read(export, build, declared, registry, actors):
    pairs = iter_selected(export / "fields.parquet", FIELDS, _mask, probe_columns=PROBE)
    with closing(pairs):
        return list(records(Decoder(build, declared, registry, actors), grouped(pairs)))


def _saved(export, manifest):
    by_index = defaultdict(list)
    cols = ["checkpoint_index", "checkpoint_id", *FIELDS]
    pairs = iter_selected(export / "checkpoint_fields.parquet", cols, _mask, probe_columns=PROBE)
    with closing(pairs):
        for batch in grouped(pairs):
            by_index[batch[0][1]["checkpoint_index"]].append(batch)
    # Include a component even if all its rows are missing. A repeated
    # checkpoint ID does not merge two checkpoint indices.
    refs = read_parquet(export / "checkpoint_net_guids.parquet", columns=["checkpoint_index"],
                        filters=[("path", "in", sorted(TARGET_NAMES))])
    rows = (pair for groups in by_index.values() for group in groups for pair in group)
    indices = checkpoint_coordinate(refs, "checkpoint_index").to_pylist()
    declared, registries, actors = snapshot_evidence(export, manifest, COMPONENTS, rows, extra_indices=indices)
    for i in sorted(registries):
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
    with ndjson_files(stage, OUTPUTS) as files:
        report = Report(files, COUNTS)
        counts = report.counts
        for row in main:
            counts["main_rows"] += len(row["windows"])
            if row["registration"]:
                counts["skeletal" if row["group_path"] == SKELETAL else "points"] += 1
            report.emit("registrations", row)
        for row in allocations(main, actors):
            counts["matches"] += row["agrees"]
            counts["reordered"] += row["arrival_index"] != row["comparison_index"]
            counts["skipped"] += len(row["skipped"])
            counts["without_skips_match"] += row["without_skips"] == row["target_id"]
            counts["arrival_mod_256_match"] += row["arrival_mod_256"] == row["target_id"]
            if prior := row["previous_use"]:
                counts["reuses"] += 1
                counts["closed_before_reuse"] += prior["closed_before"]
            report.emit("allocations", row)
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
            report.emit("ticks", tick)
        if with_checkpoints:
            join = Snapshots(main, actors)
            for row in _saved(export, manifest):
                counts["checkpoint_rows"] += len(row["windows"])
                comparison = join.compare(row)
                if comparison:
                    counts["linked_snapshots"] += 1
                    counts["matching_snapshots"] += (comparison["target_id_agrees"] and comparison["component_agrees"]
                                                     and comparison["in_lifetime"])
                report.emit("snapshots", dict(row, main=comparison))
    counts["missing"] = report.reasons["aim_missing"]
    return report.receipt(stage, SOURCES, build, with_checkpoints=with_checkpoints)


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints), prefix=".aim-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "aim-target", argv, checkpoints=True)


if __name__ == "__main__":
    sys.exit(main())
