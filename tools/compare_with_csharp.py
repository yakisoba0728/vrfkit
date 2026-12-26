"""Compare vrfkit (Rust) parser output against the C# reference parser's output.

It is a report, not a gate: vrfkit exports more than the C# parser, so
"vrfkit only" is expected, and C#-only pairs are listed under INVESTIGATE, not
gated. Only a comparison that measured nothing fails (`coverage_problems`).
NDJSON is streamed.

Usage:
    python tools/compare_with_csharp.py CSHARP_DIR VRFKIT_DIR [--out REPORT]

    CSHARP_DIR   the C# export (manifest.json, events.ndjson, movement.ndjson)
    VRFKIT_DIR   vrfkit's export of the same replay (manifest.json,
                 fields.parquet, movement.parquet)
    --out        where the report is written (default:
                 VRFKIT_DIR/comparison_report.txt); it may not be one of the
                 inputs above
"""

from __future__ import annotations

import argparse
import itertools
import math
import statistics
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterator

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.dataset as ds
import pyarrow.parquet as pq

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atomic_io import (atomic_write_text, console, iter_json_objects, load_manifest,  # noqa: E402
                       path_exists, refuse_input_path, run_file_cli)
from summary_counters import is_u64_count  # noqa: E402
from wire_bits import column_rows, column_values, read_parquet, require_u32_keys  # noqa: E402
from to_valplay_bundle import (  # noqa: E402
    CLASS_NET_CACHE_SUFFIX,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME,
)

#: C# movement rows whose values are compared.
MOVEMENT_SAMPLE = 50000


def iter_ndjson(path: Path, kind: str | None = None) -> Iterator[dict]:
    """Stream an NDJSON file; with `kind`, only records of that `type`, and a
    line not containing the word is skipped unparsed."""
    for obj in iter_json_objects(path, kind or ""):
        if kind is None or obj.get("type") == kind:
            yield obj


def listing(title: str, items: list, limit: int | None = None) -> list[str]:
    """`### title (count):`, the first `limit` items, and how many were cut."""
    lines = [f"\n### {title} ({len(items):,}):"] + [f"  {i}" for i in items[:limit]]
    if limit is not None and len(items) > limit:
        lines.append(f"  ... and {len(items) - limit} more")
    return lines


def _manifest(root):
    data = load_manifest(root)
    for section in ("stats", "counts", "quality"):
        if section in data and not isinstance(data[section], dict):
            raise ValueError(f"manifest {section} must be an object")
    groups = data.get("net_field_export_groups", [])
    if not isinstance(groups, list):
        raise ValueError("manifest net_field_export_groups must be a list")
    for group in groups:
        path = group.get("path") if isinstance(group, dict) else None
        if not isinstance(path, str) or not path:
            raise ValueError("manifest group has no path")
    return data


def compare_totals(cs_manifest: dict, vk_manifest: dict) -> str:
    """Compare packet/bunch/actor/export-group counts from both manifests."""
    lines = ["## 1. Total-count comparison\n"]
    cs_stats = cs_manifest.get("stats", {})
    cs_counts = cs_manifest.get("counts", {})
    vk_stats = vk_manifest.get("stats", {})
    vk_counts = vk_manifest.get("counts", {})

    lines.append(f"{'Metric':<20} {'C#':>12} {'vrfkit':>12} {'Match':>6}")
    lines.append("-" * 55)

    def row(label, cs_val, vk_val):
        # A key absent from a manifest is "?", never a matched 0.
        if any(v is not None and not is_u64_count(v) for v in (cs_val, vk_val)):
            raise ValueError(f"invalid manifest count for {label}")
        cs_disp, vk_disp = (f"{'?':>12}" if v is None else f"{v:>12,}"
                            for v in (cs_val, vk_val))
        match = "?" if None in (cs_val, vk_val) else "\u2713" if cs_val == vk_val else "\u2717"
        lines.append(f"{label:<20} {cs_disp} {vk_disp} {match:>6}")

    row("Packets",       cs_stats.get("packet_count"),        vk_stats.get("packet_count"))
    # A packet can contain several bunches. The reference emits both counters;
    # packets_with_bunches is neither the preferred value nor a valid fallback.
    row("Bunches",       cs_stats.get("bunch_count"),
                         vk_stats.get("bunch_count", vk_counts.get("bunch_count")))
    row("Actor opens",   cs_counts.get("actor_spawned"),      vk_counts.get("actor_opens"))
    row("Actor closes",  cs_counts.get("actor_closed"),       vk_counts.get("actor_closes"))
    key = "net_field_export_groups"
    row("Export groups", len(cs_manifest[key]) if key in cs_manifest else None,
                         len(vk_manifest[key]) if key in vk_manifest else None)
    # vrfkit keeps its movement row count under "quality", not "counts".
    row("Movement rows", cs_counts.get("movement"),
        vk_manifest.get("quality", {}).get("movement_rows"))
    row("RPCs (total)",  cs_counts.get("rpc_received"),       vk_counts.get("rpcs"))

    lines.append("")
    return "\n".join(lines)


def compare_group_paths(cs_manifest: dict, vk_manifest: dict,
                        vk_parquet_path: Path, *, groups=None) -> str:
    """Compare the set of export group paths between both manifests."""
    lines = ["## 2. Export group path set comparison\n"]

    cs_paths = {g["path"] for g in cs_manifest.get("net_field_export_groups", [])}
    vk_paths = {g["path"] for g in vk_manifest.get("net_field_export_groups", [])}

    if path_exists(vk_parquet_path):
        if groups is None:
            with pq.ParquetFile(vk_parquet_path, pre_buffer=False) as source:
                source.schema_arrow.field("group_path")  # required even on an empty table
                groups = {g for batch in source.iter_batches(columns=["group_path"], use_threads=False)
                          for g in column_values(pc.unique(batch.column("group_path")))}
        lines.append(f"vrfkit parquet distinct group_path: {len(groups)}")
    else:
        lines.append("(fields.parquet not found \u2014 using manifest only)")

    key = "net_field_export_groups"
    lines += [f"\nC# manifest groups: {len(cs_paths) if key in cs_manifest else '?'}",
              f"vrfkit manifest groups: {len(vk_paths) if key in vk_manifest else '?'}"]
    if key not in cs_manifest or key not in vk_manifest:
        return "\n".join([*lines, "Both: ?", "C# only: ?", "vrfkit only: ?", ""])
    cs_only, vk_only = sorted(cs_paths - vk_paths), sorted(vk_paths - cs_paths)
    lines += [f"Both: {len(cs_paths & vk_paths)}",
              f"C# only: {len(cs_only)}",
              f"vrfkit only: {len(vk_only)}"]
    for title, paths in (("C# only", cs_only), ("vrfkit only", vk_only)):
        if paths:
            lines += listing(title, paths, 50)

    lines.append("")
    return "\n".join(lines)


def coverage_problems(cs_pairs: set, vk_pairs: set) -> list[str]:
    """Why this comparison compared nothing, if it compared nothing.

    `cs_only` is also empty when the C# side yielded no pairs at all, so an
    empty difference alone is no result. C#-only pairs are not gated: that
    would keep a tool measuring known-incomplete coverage red forever.
    """
    if not cs_pairs and not vk_pairs:
        return ["neither side produced a single (group, field) pair: "
                "nothing was compared"]
    if not cs_pairs:
        return ["the C# side produced no (group, field) pairs at all, so "
                "'vrfkit covers everything C# has' would be vacuous"]
    if not vk_pairs:
        return ["the vrfkit side produced no (group, field) pairs at all: "
                "check fields.parquet"]
    if not (cs_pairs & vk_pairs):
        return [f"the two sides share no (group, field) pair at all "
                f"({len(cs_pairs):,} C#, {len(vk_pairs):,} vrfkit): total "
                f"disagreement, not a coverage difference"]
    return []


def coverage_lines(cs_pairs: set, vk_pairs: set) -> list[str]:
    """The C#-only / vrfkit-only breakdown, split out so it can be tested."""
    def pairs(s):
        return [f"({gp}, {fn})" for gp, fn in sorted(s)]

    both, cs_only, vk_only = cs_pairs & vk_pairs, cs_pairs - vk_pairs, vk_pairs - cs_pairs
    lines = [f"\n  Both (intersection): {len(both):,}",
             f"  C# only:             {len(cs_only):,}",
             f"  vrfkit only:         {len(vk_only):,}"]
    lines += listing("Both, sample", pairs(both), 30)
    if cs_only:
        lines += listing("C# only, INVESTIGATE", pairs(cs_only))
    elif cs_pairs:
        lines.append("\n### C# only: NONE -- vrfkit covers everything C# has!")
    else:
        lines.append("\n### C# only: NOT MEASURED -- the C# side produced no "
                     "pairs, so this says nothing about coverage.")
    return lines + listing("vrfkit only, sample", pairs(vk_only), 30)


@dataclass
class _Coverage:
    pairs: set = field(default_factory=set)
    unnamed: int = 0
    rpcs: Counter = field(default_factory=Counter)


class _Reference(_Coverage):
    """Collect all three event sections in one pass, preserving first-seen tie order."""

    def __init__(self, path):
        super().__init__()
        self.records = 0
        self.types = Counter()
        self.blobs = defaultdict(set)
        for obj in iter_json_objects(path, ("export_group_received", "rpc_received")):
            if obj.get("type") == "rpc_received":
                name = obj.get("function_name", "<unknown>")
                if not isinstance(name, str):
                    raise ValueError("invalid C# function_name")
                self.rpcs[name] += 1
            elif obj.get("type") == "export_group_received":
                self.records += 1
                self._payload(obj.get("export_group_path"), obj.get("payload"))

    def _payload(self, group, payload):
        if group is not None and not isinstance(group, str):
            raise ValueError("invalid C# export_group_path")
        if not isinstance(payload, dict):
            return
        for key, val in payload.items():
            if group and key:
                self.pairs.add((group, key))
            else:
                self.unnamed += 1
            if isinstance(val, dict) and "TypeName" in val and "BitCount" in val:
                name = val["TypeName"]
                if not isinstance(name, str):
                    raise ValueError("invalid C# blob TypeName")
                self.types[name] += 1
                self.blobs[name].add(group or "")


class _Fields(_Coverage):
    """Aggregate within each batch so local dictionary indices never cross a boundary."""

    def __init__(self, path):
        super().__init__()
        self.groups = set()
        keys = ["group_path", "field_name"]
        with pq.ParquetFile(path, pre_buffer=False) as source:
            for key in keys:
                source.schema_arrow.field(key)
            for batch in source.iter_batches(columns=keys, use_threads=False):
                grouped = pa.Table.from_batches([batch]).group_by(keys, use_threads=False)
                for group, name, n in column_rows(grouped.aggregate([([], "count_all")])):
                    if any(x is not None and not isinstance(x, str) for x in (group, name)):
                        raise ValueError("invalid fields.parquet group or field name")
                    self.groups.add(group)
                    if name == UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME:
                        continue
                    if not group or not name:
                        self.unnamed += n
                        continue
                    self.pairs.add((group, name))
                    if CLASS_NET_CACHE_SUFFIX in group:
                        self.rpcs[name.partition(".")[0]] += n


def compare_group_field_coverage(cs_events_path: Path, vk_parquet_path: Path, *, cs=None, vk=None):
    """Compare (group_path, field_name) pairs between C# events and vrfkit parquet."""
    lines = ["## 3. (Group, Field) coverage comparison\n",
             "Scanning C# events.ndjson for export_group_received..."]
    cs = cs or _Reference(cs_events_path)
    cs_pairs = cs.pairs
    lines.append(f"  Scanned {cs.records:,} export_group_received records")
    lines.append(f"  Distinct (group, field) pairs from C#: {len(cs_pairs):,}")
    lines.append(f"  C# payload fields without a group/name: {cs.unnamed:,} (excluded)")

    if not path_exists(vk_parquet_path):
        lines.append("  fields.parquet not found \u2014 cannot compare.")
        return "\n".join(lines), [f"fields.parquet not found at {vk_parquet_path}"]

    vk = vk or _Fields(vk_parquet_path)
    vk_pairs = vk.pairs
    lines.append(f"  Distinct (group, field) pairs from vrfkit: {len(vk_pairs):,}")
    lines.append(f"  vrfkit rows without a group/name: {vk.unnamed:,} (excluded)")

    lines += coverage_lines(cs_pairs, vk_pairs)
    lines.append("")
    return "\n".join(lines), coverage_problems(cs_pairs, vk_pairs)


def vrfkit_rpc_names(vk_parquet_path: Path) -> Counter:
    """vrfkit's RPC function names in fields.parquet, with their row counts.

    vrfkit writes no RPC-name column: its RPC rows are those in a ClassNetCache
    group (the rows to_valplay_bundle.py builds rpc_received from), and the
    function is the field_name before the first '.' ("Func.Param", "Func._hN",
    or a zero-parameter RPC's bare "Func"). The group check keeps array leaves
    such as "Rounds[3].Score" out. A ClassNetCache custom-delta property
    (`ActiveGameplayEffects` on 02d4d478) counts among the functions, as the
    bundle publishes it.
    """
    return _Fields(vk_parquet_path).rpcs


def rpc_name_lines(cs_names: set, vk_names: set) -> list[str]:
    """The C#-only / vrfkit-only RPC names, the way `coverage_lines` splits
    pairs: a C# side with no names at all is not measured, never NONE."""
    cs_only, vk_only = sorted(cs_names - vk_names), sorted(vk_names - cs_names)
    lines = [f"  Both: {len(cs_names & vk_names)}",
             f"  C# only: {len(cs_only)}",
             f"  vrfkit only: {len(vk_only)}"]
    if not cs_names:
        lines.append("\n### C# only: NOT MEASURED -- the C# side has no rpc_received "
                     "records, so this says nothing about vrfkit.")
    elif cs_only:
        lines += listing("C# only, INVESTIGATE", cs_only)
    else:
        lines.append("\n### C# only: NONE -- vrfkit emits every RPC name the C# side has.")
    return lines + listing("vrfkit only, sample", vk_only, 30)


def compare_rpc_names(cs_events_path: Path, vk_parquet_path: Path, *, cs=None, vk=None) -> str:
    """Compare RPC function names between the two parsers."""
    lines = ["## 4. RPC name comparison\n"]
    cs_rpc_names = (cs or _Reference(cs_events_path)).rpcs
    lines.append(f"  C# RPC distinct names: {len(cs_rpc_names)}")
    lines.append(f"  C# RPC total records: {sum(cs_rpc_names.values()):,}")

    if path_exists(vk_parquet_path):
        vk_rpc_names = (vk or _Fields(vk_parquet_path)).rpcs
        lines.append(f"  vrfkit RPC distinct names: {len(vk_rpc_names)} (field_name "
                     f"prefixes of {sum(vk_rpc_names.values()):,} ClassNetCache rows)")
        lines += rpc_name_lines(set(cs_rpc_names), set(vk_rpc_names))
    else:
        lines.append("  fields.parquet not found -- vrfkit's RPC names NOT MEASURED.")

    lines.append("\n  C# RPC function_name breakdown:")
    for name, count in cs_rpc_names.most_common():
        lines.append(f"    {name}: {count:,}")

    lines.append("")
    return "\n".join(lines)


#: One statistic per label: the C# member, its axes and the vrfkit columns.
MOVEMENT_STATISTICS = (
    ("Position (max axis)", "position", ("x", "y", "z"), ("pos_x", "pos_y", "pos_z")),
    ("Yaw", "yaw", None, ("yaw",)),
    ("Pitch", "pitch", None, ("pitch",)),
    ("Velocity (max axis)", "velocity", ("x", "y", "z"), ("vel_x", "vel_y", "vel_z")),
)


def _has_identity(row: dict, identity_columns: bool) -> bool:
    return (identity_columns and row.get("packet_id") is not None
            and row.get("timestamp") is not None)


def _movement_sample(cs_movement_path: Path, identity_columns: bool) -> list:
    """(time_ms, character, row) for the sampled C# rows that can be joined."""
    sample = []
    for i, obj in enumerate(itertools.islice(iter_ndjson(cs_movement_path), MOVEMENT_SAMPLE)):
        for key in ("time_ms", "shooter_character_net_guid"):
            if obj.get(key) is not None:
                require_u32_keys(i, obj, "movement.ndjson", key)
        if obj.get("packet_id") is not None and not is_u64_count(obj["packet_id"]):
            raise ValueError(f"movement.ndjson row {i} has invalid packet_id")
        if obj.get("timestamp") is not None and type(obj["timestamp"]) not in (int, float):
            raise ValueError(f"movement.ndjson row {i} has invalid timestamp")
        time_ms, char_guid = obj.get("time_ms"), obj.get("shooter_character_net_guid")
        if char_guid is not None and (time_ms is not None or _has_identity(obj, identity_columns)):
            sample.append((time_ms, char_guid, obj))
    return sample


def _movement_candidates(vk_movement_path: Path, sample: list, identity_columns: bool) -> tuple:
    """(columns, rows by (time_ms, character), rows by exact identity) for the
    vrfkit rows the sample can reach."""
    times = [t for t, _, row in sample if not _has_identity(row, identity_columns)]
    # movement.parquet's schema is fixed and non-nullable (vrf-export's movement_schema).
    columns = ["time_ms", "character_net_guid", "pos_x", "pos_y", "pos_z", "yaw", "pitch",
               "vel_x", "vel_y", "vel_z"]
    candidate_filter = (((ds.field("time_ms") >= max(0, min(times) - 1))
                         & (ds.field("time_ms") <= max(times) + 1)) if times else ds.scalar(False))
    strong_packet_ids = {row["packet_id"] for _t, _g, row in sample if _has_identity(row, identity_columns)}
    if strong_packet_ids:
        columns += ["packet_id", "timestamp"]
        # Display time is not part of the strong identity. Retain every
        # candidate packet even when its display timestamp disagrees.
        candidate_filter |= ds.field("packet_id").isin(pa.array(sorted(strong_packet_ids), type=pa.uint64()))
    table = read_parquet(vk_movement_path, columns=columns, filters=candidate_filter)
    for name in columns:
        kind = table[name].type
        numeric = pa.types.is_integer(kind) or pa.types.is_floating(kind)
        if not numeric or name in ("time_ms", "character_net_guid", "packet_id") and not pa.types.is_integer(kind):
            raise ValueError(f"invalid movement.parquet column {name}")
    vk = {name: column_values(table.column(name)) for name in columns}
    by_time: defaultdict[tuple[int, int], list[int]] = defaultdict(list)
    by_identity: defaultdict[tuple, list[int]] = defaultdict(list)
    for i, key in enumerate(zip(vk["time_ms"], vk["character_net_guid"])):
        if times:
            by_time[key].append(i)
        if strong_packet_ids:
            by_identity[(vk["packet_id"][i], vk["character_net_guid"][i], vk["timestamp"][i])].append(i)
    return vk, by_time, by_identity


def _compare_row(cs_row: dict, vk: dict, index: int, errors: dict) -> bool:
    """Add one joined pair's differences; True when a non-finite value broke one
    (`max` keeps its first value when a later one is NaN, hiding the error)."""
    non_finite = False
    for label, member, axes, columns in MOVEMENT_STATISTICS:
        value = cs_row.get(member)
        if axes is None:
            cs_vals = [value]
        else:
            cs_vals = [value.get(axis) for axis in axes] if isinstance(value, dict) else [None]
        # A value the C# row lacks is not compared, never read as 0.
        if None in cs_vals:
            continue
        if any(type(c) not in (int, float) for c in cs_vals):
            raise ValueError(f"invalid C# movement {member}")
        diffs = [abs(c - vk[column][index]) for c, column in zip(cs_vals, columns)]
        if all(map(math.isfinite, diffs)):
            errors[label].append(max(diffs))
        else:
            non_finite = True
    return non_finite


def _join_movement(sample: list, vk: dict, by_time: dict, by_identity: dict,
                   identity_columns: bool) -> tuple:
    """Match each sampled C# row to at most one vrfkit row; (errors, counts)."""
    errors: dict[str, list[float]] = {label: [] for label, *_ in MOVEMENT_STATISTICS}
    counts: Counter = Counter()
    used: set[int] = set()
    reserved: set[int] = set()

    def available(indices, *, legacy=False):
        return [index for index in indices if index not in used
                and (not legacy or index not in reserved)]

    # Reserve strong identities before any legacy row can consume a candidate.
    def priority(entry):
        t, guid, row = entry
        if _has_identity(row, identity_columns):
            return 0
        return 1 if (t, guid) in by_time else 2

    for t, g, cs_row in sorted(sample, key=priority):
        strong = _has_identity(cs_row, identity_columns)
        if strong:
            candidates = available(by_identity.get((cs_row["packet_id"], g, cs_row["timestamp"]), ()))
        else:
            candidates = available(by_time.get((t, g), ()), legacy=True)
            if not candidates:
                candidates = available([*by_time.get((t - 1, g), ()), *by_time.get((t + 1, g), ())],
                                       legacy=True)
        if not candidates:
            counts["missed"] += 1
            counts["unmatched_identity"] += strong
            continue
        if len(candidates) != 1:
            if strong:
                # Duplicated identities remain ambiguous to other strong rows,
                # but cannot be repurposed as a weaker display-time match.
                reserved.update(candidates)
            counts["ambiguous"] += 1
            continue
        used.add(candidates[0])
        counts["joined"] += 1
        counts["non_finite"] += _compare_row(cs_row, vk, candidates[0], errors)
    return errors, counts


def _statistics_lines(errors: dict, joined: int) -> list[str]:
    lines = [f"\n  Error statistics (over {joined:,} joined rows):"]
    for label, vals in errors.items():
        if not vals:
            lines.append(f"  {label}: no data")
            continue
        vals.sort()
        lines.append(f"  {label} ({len(vals):,} rows): max={vals[-1]:.4f}, "
                     f"mean={statistics.mean(vals):.4f}, p99={vals[int(len(vals) * 0.99)]:.4f}, "
                     f"median={statistics.median(vals):.4f}")
    return lines


def compare_movement(cs_movement_path: Path, vk_movement_path: Path) -> str:
    """Compare sampled moves by packet, character and movement timestamp.

    Older exports without identity metadata use display time (+-1 ms). An
    ambiguous identity is reported, never selected by position or velocity.
    """
    lines = ["## 5. Movement value comparison\n"]

    if not path_exists(cs_movement_path):
        lines.append("C# movement.ndjson not found.")
        return "\n".join(lines)
    if not path_exists(vk_movement_path):
        lines.append("vrfkit movement.parquet not found.")
        return "\n".join(lines)

    with cs_movement_path.open("r", encoding="utf-8") as f:
        cs_row_count = sum(1 for _ in f)
    with pq.ParquetFile(vk_movement_path, pre_buffer=False) as source:
        vk_row_count = source.metadata.num_rows
        vk_columns = source.schema_arrow.names
    lines += [f"C# movement rows (in file): {cs_row_count:,}",
              f"vrfkit movement rows: {vk_row_count:,}",
              f"Difference: {vk_row_count - cs_row_count:,} (vrfkit - C#)",
              f"vrfkit movement columns: {vk_columns}",
              f"\nSampling first {MOVEMENT_SAMPLE:,} C# rows for value comparison..."]

    identity_columns = {"packet_id", "timestamp"}.issubset(vk_columns)
    sample = _movement_sample(cs_movement_path, identity_columns)
    if not sample:
        lines.append("No C# samples found.")
        return "\n".join(lines)

    candidates = _movement_candidates(vk_movement_path, sample, identity_columns)
    errors, counts = _join_movement(sample, *candidates, identity_columns)
    identity_rows = sum(_has_identity(row, identity_columns) for _t, _g, row in sample)
    joined = counts["joined"]
    lines += [
        f"  Joined: {joined:,} / {len(sample):,} ({100*joined/len(sample):.1f}%)",
        f"  Missed (no match under selected join): {counts['missed']:,}",
        f"  Ambiguous (multiple candidate rows): {counts['ambiguous']:,}",
        f"  Exact identity rows: {identity_rows:,}",
        f"  Unmatched exact identities: {counts['unmatched_identity']:,}",
        f"  Legacy rows (identity metadata absent): {len(sample) - identity_rows:,}",
        "  Join method: exact (packet_id, character_net_guid, movement timestamp)",
        "  Legacy only: exact (time_ms, character_net_guid), then \u00b11ms; ambiguous candidates are not compared",
        f"  Non-finite rows: {counts['non_finite']:,} (left out of the statistic they broke)",
    ]
    lines += _statistics_lines(errors, joined)
    lines.append("")
    lines.append("  Comparison only: numeric tolerances are not applied; nonzero differences require interpretation.")
    return "\n".join(lines)


def compare_raw_blobs(cs_events_path: Path, *, cs=None) -> str:
    """Count the C# side's {BitCount, Data, TypeName} blobs by TypeName; the
    vrfkit side is not measured here."""
    lines = ["## 6. C# raw blob TypeNames\n"]

    cs = cs or _Reference(cs_events_path)
    typename_counts, blob_groups = cs.types, cs.blobs
    lines.append(f"Distinct TypeName values in C# blobs: {len(typename_counts)}")
    lines.append(f"Total blob instances: {sum(typename_counts.values()):,}")
    lines.append(f"\n{'TypeName':<50} {'Count':>8}  Groups (sample)")
    lines.append("-" * 90)
    for tname, count in typename_counts.most_common():
        groups_str = "; ".join(g.split("/")[-1] for g in sorted(blob_groups[tname])[:3])
        lines.append(f"{tname:<50} {count:>8}  {groups_str}")

    lines.append("")
    return "\n".join(lines)


def parse_args(argv):
    parser = argparse.ArgumentParser(
        description="Compare vrfkit's export of a replay with the C# reference parser's.",
        epilog="Exit 1 when the comparison measured nothing; the report is otherwise "
               "informational.")
    parser.add_argument("csharp_dir", type=Path, help="the C# export directory")
    parser.add_argument("vrfkit_dir", type=Path, help="vrfkit's export of the same replay")
    parser.add_argument("--out", type=Path, default=None,
                        help="report path (default: <vrfkit_dir>/comparison_report.txt)")
    return parser.parse_args(argv)


def _report(cs_dir, vk_dir):
    cs_events = cs_dir / "events.ndjson"
    vk_fields = vk_dir / "fields.parquet"
    cs_manifest, vk_manifest = _manifest(cs_dir), _manifest(vk_dir)

    cs = _Reference(cs_events)
    vk = _Fields(vk_fields) if path_exists(vk_fields) else None
    report_parts = [
        "# vrfkit vs C# Parser Comparison Report\n",
        f"Replay: {cs_manifest.get('source_file', 'unknown')}",
        f"Build: {cs_manifest.get('replay_build', 'unknown')}",
        f"Duration: {cs_manifest.get('duration_ms', 'unknown')} ms\n",
        compare_totals(cs_manifest, vk_manifest),
        compare_group_paths(cs_manifest, vk_manifest, vk_fields, groups=vk and vk.groups),
    ]
    coverage_text, problems = compare_group_field_coverage(cs_events, vk_fields, cs=cs, vk=vk)
    report_parts += [
        coverage_text,
        compare_rpc_names(cs_events, vk_fields, cs=cs, vk=vk),
        compare_movement(cs_dir / "movement.ndjson", vk_dir / "movement.parquet"),
        compare_raw_blobs(cs_events, cs=cs),
    ]

    return "\n".join(report_parts), problems


def main(argv=None):
    args = parse_args(sys.argv[1:] if argv is None else argv)
    cs_dir, vk_dir = args.csharp_dir, args.vrfkit_dir
    out_path = args.out if args.out is not None else vk_dir / "comparison_report.txt"
    try:
        # An --out naming an input would replace the data being compared.
        refuse_input_path(out_path, [
            Path(__file__),
            *(cs_dir / name for name in ("manifest.json", "events.ndjson", "movement.ndjson")),
            *(vk_dir / name for name in ("manifest.json", "fields.parquet", "movement.parquet")),
        ])
        full_report, problems = _report(cs_dir, vk_dir)
    except (OSError, ValueError, TypeError, KeyError, OverflowError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 2
    console(full_report)
    atomic_write_text(out_path, full_report)
    console(f"\n[Report written to {out_path}]")

    # A report, but not one that finishes quietly after comparing nothing.
    if problems:
        print(f"\nFAILED: {len(problems)} reason(s) this comparison measured "
              f"nothing", file=sys.stderr)
        for line in problems:
            console(f"    {line}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    raise SystemExit(run_file_cli(main, error_code=2))
