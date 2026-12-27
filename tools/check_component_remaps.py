#!/usr/bin/env python3
"""Check Blueprint instance remaps in KNOWN_SUBOBJECT_CLASS_PATHS against a replay.

Judge RepLayout and ClassNetCache rows separately. A pair breaks if any
matching rows retain a bare instance name. RepLayout traffic under a
ClassNetCache-only leaf is informational. Some ClassNetCache pairs also
resolve by instance name, so either route can cover the same rows.

A renamed leaf can leave the old pair absent or apparently healthy. Compare
the two lists of unclaimed bare groups with a previous build. Use --verbose
to include every group.

Exit 1 for a broken pair, a malformed table or no observed pairs.
Exit 2 if the export lacks fields.parquet.

    python tools/check_component_remaps.py --export DIR
"""

from __future__ import annotations

import argparse
import collections
import re
import sys
from pathlib import Path
from typing import NamedTuple

from atomic_io import console, is_file
from overlay_mirror import STR, ParseError, array_items, declaration, require_unique, unescape

REPO = Path(__file__).resolve().parents[1]
PATHS_RS = REPO / "crates" / "vrfkit" / "src" / "sink" / "paths.rs"

#: One `(leaf, class path, GroupKind)` tuple of the remap table, on one line
#: or rustfmt-wrapped. Any absolute target path is read (`/Script/...` and
#: Blueprint `/Game/..._C`); `unparsed_entries` fails a pair it cannot read.
PAIR_RE = re.compile(
    r"\(\s*" + STR + r",\s*" + STR + r",\s*GroupKind::(\w+)\s*,?\s*\)", re.S
)

#: Field names that mark a ClassNetCache block rather than a RepLayout property.
CNC_MARKERS = ("_cnc_h", "__vrfkit_unresolved_class_net_cache_payload__")


def is_cnc_row(field_names):
    """The mask of `CNC_MARKERS` rows; a null name is not one."""
    import pyarrow.compute as pc

    mask = pc.match_substring(field_names, CNC_MARKERS[0])
    for marker in CNC_MARKERS[1:]:
        mask = pc.or_(mask, pc.match_substring(field_names, marker))
    return pc.fill_null(mask, False)


#: A ClassNetCache pair routes its leaf's blocks to the target path plus this.
CNC_GROUP_SUFFIX = "_ClassNetCache"

#: Rows per streamed Parquet batch in `row_counts`.
BATCH_SIZE = 65_536


class Verdict(NamedTuple):
    leaf: str
    native: str
    state: str
    detail: str


def table_source() -> str:
    """The body of the Rust remap table, as text; empty if its markers are absent."""
    src = PATHS_RS.read_text(encoding="utf-8")
    header = declaration(src, r"const KNOWN_SUBOBJECT_CLASS_PATHS\b", PATHS_RS.name, missing=None)
    if header is None:
        return ""
    end = src.find("\n];", header.end())
    return src[header.start():end] if end >= 0 else ""


def _declarations(table):
    body = re.sub(r"^\s*const KNOWN_SUBOBJECT_CLASS_PATHS\b[^=]*=\s*&\s*\[", "", table)
    return array_items("KNOWN_SUBOBJECT_CLASS_PATHS", body.strip().removesuffix("];"), PAIR_RE)


def remap_entries(table: str | None = None) -> list[tuple[str, str, str]]:
    """(leaf, absolute class path, GroupKind) for each readable mapping."""
    table = table_source() if table is None else table
    pairs = ((unescape(leaf), unescape(path), kind) for leaf, path, kind in _declarations(table))
    return [p for p in pairs if p[0] and p[1].startswith("/")]


def unparsed_entries(table: str, entries) -> int:
    """Count every declaration omitted for a missing leaf or a relative class path."""
    return sum(1 for _ in _declarations(table)) - len(entries)


def checked_remaps(table: str):
    entries = remap_entries(table)
    if not entries:
        raise ParseError(f"parsed no pairs out of {PATHS_RS.name}")
    missing = unparsed_entries(table, entries)
    if missing:
        raise ParseError(f"{missing} remap entries in {PATHS_RS.name} did not parse")
    for leaf, _, kind in entries:
        if kind not in ("RepLayout", "ClassNetCache"):
            raise ParseError(f"{leaf} has unsupported GroupKind {kind!r}")
    require_unique("KNOWN_SUBOBJECT_CLASS_PATHS", ((leaf, kind) for leaf, _, kind in entries))
    return entries


def class_net_cache_verdict(leaf, native, rows_by_group, cnc_bare) -> Verdict:
    """The leaf's ClassNetCache rows against `<native>_ClassNetCache`, strictly.

    Bare is tested first and alone decides `broken`: the class group also
    takes blocks that reach it without the table (78 rows beside 5,247 bare
    on a 13.01 export with the remap broken). The leaf's RepLayout rows, which
    the pair does not route, go in the detail, never the state.
    """
    routed = rows_by_group.get(native + CNC_GROUP_SUFFIX, 0)
    bare = cnc_bare.get(leaf, 0)
    rep_layout = rows_by_group.get(leaf, 0)
    note = (f"; {rep_layout} RepLayout rows under the leaf, which a ClassNetCache "
            f"pair does not remap" if rep_layout else "")
    if bare:
        return Verdict(
            leaf, native, "broken",
            f"{bare} ClassNetCache rows still bare ({routed} on the class's "
            f"{CNC_GROUP_SUFFIX} group); a working ClassNetCache remap leaves none"
            + note)
    if routed:
        return Verdict(leaf, native, "ok",
                       f"{routed} rows on the {CNC_GROUP_SUFFIX} group, 0 still bare"
                       + note)
    return Verdict(leaf, native, "absent",
                   "no ClassNetCache rows in this replay" + note)


def verdicts(entries, rows_by_group, cnc_bare=None) -> list[Verdict]:
    """Classify each `(leaf, target, kind)` entry against `{group_path: rows}`.

    A kind with no rule raises ValueError, so a `GroupKind` added in paths.rs
    cannot pass its pairs unjudged.
    """
    cnc_bare = cnc_bare or {}
    out = []
    for leaf, native, kind in entries:
        if kind == "ClassNetCache":
            out.append(class_net_cache_verdict(leaf, native, rows_by_group, cnc_bare))
            continue
        if kind != "RepLayout":
            raise ValueError(f"{leaf} has GroupKind {kind!r}, which no verdict rule covers")
        native_rows = rows_by_group.get(native, 0)
        bare_rows = rows_by_group.get(leaf, 0)
        if not native_rows and not bare_rows:
            out.append(Verdict(leaf, native, "absent", "not in this replay"))
        elif bare_rows:
            out.append(Verdict(
                leaf, native, "broken",
                f"{bare_rows} RepLayout rows still bare ({native_rows} on the "
                f"class group); a working RepLayout remap leaves none"))
        else:
            out.append(Verdict(leaf, native, "ok", f"{native_rows} rows, 0 still bare"))
    return out


def unmapped_bare_groups(rows_by_group, entries, min_rows: int = 1) -> list:
    """`(group, rows)` for bare groups no pair claims, worst first: where a
    renamed component appears. Native `/Script/...` paths are the targets,
    so they are excluded. Pass each of the two maps from `row_counts`
    separately to keep both kinds of traffic visible.
    """
    leaves = {entry[0] for entry in entries}
    return sorted(
        ((group, rows) for group, rows in rows_by_group.items()
         if not group.startswith("/") and group not in leaves and rows >= min_rows),
        key=lambda kv: (-kv[1], kv[0]),
    )


def row_counts(export_dir: Path) -> tuple[dict, dict]:
    """`({group_path: rows}, {bare group: ClassNetCache rows})`.

    A native (`/`-rooted) group counts every row; a bare group puts its
    RepLayout rows in the first map and its `CNC_MARKERS` rows in the second,
    so each row counts once. A null `group_path` belongs to no group and is
    skipped. Streamed in Arrow batches, projecting only the two columns.
    """
    import pyarrow as pa
    import pyarrow.parquet as pq
    from wire_bits import require_projection, require_text_columns, text_mask

    out, cnc_bare = {}, {}
    with pq.ParquetFile(export_dir / "fields.parquet", pre_buffer=False) as source:
        columns = ["group_path", "field_name"]
        require_projection(source, columns)
        require_text_columns(source.schema_arrow, *columns)
        for batch in source.iter_batches(batch_size=BATCH_SIZE, columns=columns, use_threads=False):
            grouped = pa.table({
                "group": batch.column("group_path"),
                "cnc": text_mask(batch, "field_name", is_cnc_row),
            }).group_by("group", use_threads=False).aggregate([([], "count_all"), ("cnc", "sum")])
            for group, rows, cnc_rows in zip(grouped["group"].to_pylist(),
                                             grouped["count_all"].to_pylist(),
                                             grouped["cnc_sum"].to_pylist()):
                if group is None:
                    continue
                if group.startswith("/"):
                    out[group] = out.get(group, 0) + rows
                else:
                    out[group] = out.get(group, 0) + rows - cnc_rows
                    cnc_bare[group] = cnc_bare.get(group, 0) + cnc_rows
    return out, cnc_bare


def class_net_cache_leaf_rep_layout_rows(rows_by_group, entries) -> int:
    """Count only ClassNetCache-only leaves. Dual mappings have a verdict
    of their own for RepLayout rows."""
    layouts = {leaf for leaf, _, kind in entries if kind == "RepLayout"}
    return sum(rows_by_group.get(leaf, 0) for leaf, _, kind in entries
               if kind == "ClassNetCache" and leaf not in layouts)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--export", type=Path, required=True,
                    help="directory written by `vrfkit export`")
    ap.add_argument("--verbose", action="store_true",
                    help="list every pair and every unclaimed group")
    args = ap.parse_args(argv)

    fields = args.export / "fields.parquet"
    import pyarrow as pa
    try:
        if not is_file(fields):
            console(f"FAILED: no fields.parquet in {args.export}", file=sys.stderr)
            return 2
        entries = checked_remaps(table_source())
        rows, cnc_bare = row_counts(args.export)
        results = verdicts(entries, rows, cnc_bare)
    except (OSError, ValueError, KeyError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1
    tally = collections.Counter(v.state for v in results)

    for v in results:
        if v.state == "broken" or args.verbose:
            console(f"  {v.state:<7} {v.leaf} -> {v.native.split('.')[-1]}: {v.detail}")

    print(f"{len(entries)} remaps: {tally['ok']} ok, {tally['absent']} absent, "
          f"{tally['broken']} broken")
    # Unconditional, zero included: see class_net_cache_leaf_rep_layout_rows.
    print(f"{class_net_cache_leaf_rep_layout_rows(rows, entries)} RepLayout row(s) "
          f"under the leaves of the ClassNetCache pairs, which do not remap "
          f"RepLayout blocks (reported, not a failure)")

    # Where a rename shows up (no verdict can see one), printed pass or fail.
    for kind, counts in (("RepLayout", rows), ("ClassNetCache", cnc_bare)):
        suspects = unmapped_bare_groups(counts, entries)
        print(f"\n{len(suspects)} unclaimed {kind} group(s)")
        for group, n in suspects if args.verbose else suspects[:10]:
            console(f"  {n:>8,}  {group}")
        if len(suspects) > 10 and not args.verbose:
            print(f"  ... and {len(suspects) - 10} more (--verbose lists all)")

    if tally["broken"]:
        print("\nFAILED: a remap stopped matching -- its rows are still "
              "arriving under the bare leaf instead of reaching the native "
              "group. Check that the pair still spells the leaf the way this "
              "replay declares it; if the component was RENAMED the leaf would "
              "be gone from the export entirely and would show up in the "
              "unclaimed list above, not here. Re-derive the pair from the "
              "cooked asset (docs/DATA.md) rather than guessing a new name.",
              file=sys.stderr)
        return 1
    if not tally["ok"]:
        print(f"\nFAILED: nothing checked -- not one of the {len(entries)} remap "
              f"pairs appears in this export. A real match exercises many of "
              f"them, so this is an empty or wrong export rather than a clean "
              f"result.", file=sys.stderr)
        return 1
    print(f"\nOK: {tally['ok']} remap(s) are doing work; {tally['absent']} do "
          f"not appear in this replay, which says nothing about them. A "
          f"renamed component is not covered by this verdict -- read the "
          f"unclaimed bare groups above against the previous build.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
