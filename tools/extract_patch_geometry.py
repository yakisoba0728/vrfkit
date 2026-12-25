"""Recover patch component writes and compare fragment identities and geometry.

Requires an export with checkpoints. Uses the main stream for histories.
All ground windows and prefix writes are retained, including rejected rows.
See docs/GROUND_VOLUMES.md for the scope of the comparisons.
"""
from __future__ import annotations

from collections import Counter, defaultdict
from contextlib import closing
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, run_report_cli, sha256_file as sha, staged_output, write_line
from effect_links import witness
import extract_ground_volumes as ground
from extract_patch_effects import volumes
import patch_components as components
from patch_effects import actors
from patch_profile import profile
from replication_schema import main_declarations, registries
from wire_bits import PendingTuples, WireError, column_records, iter_selected, read_parquet, text_mask

INPUTS = ground.INPUTS
PENDING_LIMIT = 32 << 20  # Per stream. Either stream can fall back independently.
OUTPUTS = ("components", "prefix", "fragments")
SOURCES = (
    "extract_patch_geometry.py", "patch_components.py", "patch_fragments.py", "patch_geometry.py",
    "patch_profile.py", "fragment_paths.py", "extract_patch_effects.py", "patch_effects.py",
    "extract_ground_volumes.py", "effect_links.py", "inventory_slots.py", "replication_schema.py",
    "wire_bits.py", "atomic_io.py",
)
COUNTERS = (
    "components", "unobserved", "prefix_rows", "prefix_decoded", "components_with_cells",
    "windows", "cell_writes", "network_items", "pairs", "first_seen_status_3", "resends",
    "flag_true", "final_counts", "final_matches", "status_01", "status_01_agree",
    "point_means", "point_means_match", "corner_distances", "step_counts", "origin_paths", "off_grid_distances",
    "one_matching_ray", "multiple_matching_rays", "no_matching_ray", "rejected",
)
ACTOR_COLUMNS = ["actor_net_guid", "class_path", "event", "time_ms", "packet_id", "channel_index",
                 "spawn_x", "spawn_y", "spawn_z", "spawn_yaw"]


def _prefix_mask():
    groups = pa.array(list(ground.ROUTE_BY_GROUP))
    names = pa.array(list(ground.WINDOW_KINDS))

    def mask(batch):
        return pc.and_(text_mask(batch, "group_path", pc.is_in, groups),
                       pc.invert(text_mask(batch, "field_name", pc.is_in, names)))

    return mask


def _prefix_columns(stream):
    columns = [*ground.COLUMNS, "value_bool", "value_i64", "value_f64", "value_str"]
    if stream != "fields":
        columns.append("checkpoint_index")
    return columns


def prefixes(export, *, pending=None):
    for stream in ground.STREAMS:
        path = export / f"{stream}.parquet"
        rows = (iter_selected(path, _prefix_columns(stream), _prefix_mask()) if pending is None
                else pending[stream].dict_rows(path))
        with closing(rows):
            for i, row in rows:
                yield stream, i, row


def _write_prefix(build, stream, row, i, patches, opened, declared, guids, conflict):
    if stream != "fields":
        raise WireError("unvalidated_checkpoint_route")
    if conflict:
        raise WireError("declaration_conflict")
    actor = row["actor_net_guid"]
    patch = patches.get(actor)
    if patch is None:
        raise WireError("component_actor")
    if (row["channel_index"] != opened[actor]["channel_index"]
            or row["packet_id"] < opened[actor]["packet_id"]):
        raise WireError("component_prefix_channel")
    record = components.decode(build, patch, row, i, declared, guids)
    name = record["declaration"][0]
    if name in patch.prefix:
        raise WireError("component_duplicate_member")
    patch.prefix[name] = {k: record[k] for k in ("physical_row_ordinal", "time_ms", "packet_id", "value")}
    return dict(record, status="decoded")


def _count(comparison, counts):
    if comparison["matches_point_mean_f32"] is not None:
        counts["point_means"] += 1
        counts["point_means_match"] += comparison["matches_point_mean_f32"]
    circle = comparison["circle"]
    if circle is not None and comparison["status"] in (0, 1):
        counts["status_01"] += 1
        counts["status_01_agree"] += circle["outer_evidence"] == comparison["status"]
    for point in comparison["vertices"]:
        path = point["path"]
        if path is not None:
            counts["corner_distances"] += 1
            counts["step_counts"] += path["step_counts"] is not None
            counts["origin_paths"] += path["origin_path"]
        elif point["rays"] is not None:
            counts["off_grid_distances"] += 1
            k = point["matching_rays"]
            counts[("no_matching_ray", "one_matching_ray", "multiple_matching_rays")[min(k, 2)]] += 1


def _component(build, patch, start, windows, guids, bad, counts, reasons, output):
    base = {
        "patch_net_guid": patch.actor, "patch_class": patch.path, "component_net_guid": patch.component,
        "open": start, "close_ms": patch.closed, "prefix": patch.prefix, "history": None,
        "frame": None, "child_matches_shape": None, "final": None,
    }
    if bad:
        return dict(base, status="prefix_rejected")
    if not windows and not patch.prefix:
        counts["unobserved"] += 1
        return dict(base, status="unobserved")
    try:
        summary, writes = profile(build, patch, start, windows, guids)
    except WireError as exc:
        if str(exc) != "component_ground_window":  # Already counted by the ground reader.
            reasons[str(exc)] += 1
        return dict(base, status=str(exc))
    counts["components"] += 1
    counts["components_with_cells"] += bool(writes)
    for key in ("windows", "cell_writes", "network_items", "pairs", "first_seen_status_3", "resends", "flag_true"):
        counts[key] += summary["history"][key]
    if summary["final"]:
        counts["final_counts"] += 1
        counts["final_matches"] += summary["final"]["matches_network_items"]
    for row in writes:
        _count(row, counts)
        write_line(output, row)
    return dict(base, **summary, status="decoded")


def write(export, stage):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    # Finish ground validation before interpreting any prefix rows.
    mask = _prefix_mask()
    pending = {s: PendingTuples(mask, _prefix_columns(s), limit_bytes=PENDING_LIMIT)
               for s in ground.STREAMS}
    source = ground._extract(export, stage / "ground", pending)
    conflict = source["declarations"]["schema_error"] == "declaration_conflict"
    declared = main_declarations(manifest).get(ground.CLASS_GROUP, {})
    guids = registries(export, False)[0][None]
    events = list(column_records(read_parquet(export / "actors.parquet", columns=ACTOR_COLUMNS)))
    patches = actors(events)
    opened = {r["actor_net_guid"]: r for r in events
              if r["event"] == "open" and r["actor_net_guid"] in patches}
    del events
    counts = Counter(dict.fromkeys(COUNTERS, 0))
    reasons, bad = Counter(), set()
    with (stage / "prefix.ndjson").open("w", encoding="utf-8", newline="\n") as sink, \
            closing(prefixes(export, pending=pending)) as rows:
        for stream, i, row in rows:
            counts["prefix_rows"] += 1
            try:
                record = _write_prefix(build, stream, row, i, patches, opened, declared, guids, conflict)
                counts["prefix_decoded"] += 1
            except WireError as exc:
                reasons[str(exc)] += 1
                record = dict(witness(row, i, None), status=str(exc))
                if stream == "fields":
                    bad.add(row["actor_net_guid"])
            write_line(sink, dict(record, population=stream, checkpoint_index=row.get("checkpoint_index")))
    groups = defaultdict(list)
    unassigned = []
    with closing(volumes(stage / "ground")) as records:
        for i, _, identity, data in records:
            actor = identity["actor_net_guid"]
            if actor in patches:
                groups[actor].append(data)
            elif data[0]["status"] == "decoded_exact":
                reasons["unassigned_window"] += 1
                unassigned.append(i)
    with (stage / "components.ndjson").open("w", encoding="utf-8", newline="\n") as summaries, \
            (stage / "fragments.ndjson").open("w", encoding="utf-8", newline="\n") as output:
        for actor, patch in patches.items():
            record = _component(build, patch, opened[actor], groups[actor], guids,
                                actor in bad, counts, reasons, output)
            write_line(summaries, record)
    counts["rejected"] = source["counts"]["rejected"] + sum(reasons.values())
    return {
        "schema_version": 1, "replay_build": build, "counts": dict(counts),
        "rejection_reasons": dict(reasons), "ground_rejection_reasons": source["rejection_reasons"],
        "unassigned_window_ordinals": unassigned, "ground_receipt_sha256": sha(stage / "ground" / "receipt.json"),
        "output_sha256": {k + ".ndjson": sha(stage / (k + ".ndjson")) for k in OUTPUTS},
        "source_sha256": {k: sha(Path(__file__).with_name(k)) for k in SOURCES},
        "scope": ("Main-stream retrospective comparisons. Paths and fitted grids can use later rows "
                  "and different heights. No inferred time of application or player contact."),
    }


def extract(export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".patch-geometry-")


def report_failures(receipt):
    if receipt["counts"]["rejected"]:
        print(json.dumps([receipt["rejection_reasons"], receipt["ground_rejection_reasons"]]), file=sys.stderr)
    return receipt["counts"]["rejected"]


def main():
    return run_report_cli(__doc__, extract, "patch-geometry", summaries=("counts",),
                          error_detail=True, failure=report_failures)


if __name__ == "__main__":
    raise SystemExit(main())
