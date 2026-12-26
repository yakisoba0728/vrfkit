"""Count physical typed rows in exports.

Inputs are exports or parents of exports, read-only; the JSON report goes to
stdout. A typed row has at least one non-null value_i64/f64/bool/str, 0,
False and "" included; several populated columns count once and are
reported separately. Not a percentage of game facts understood.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from functools import partial
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import console, is_file, load_manifest, path_exists
from export_scan import discover_exports, skipped_report
from wire_bits import VALUE_COLUMNS, value_masks

#: Most export scanners at once, as in summarize_unresolved_fields.py.
MAX_JOBS = 16
TABLES = ("fields", "checkpoint_fields")

#: Export directories named directly, or the direct child exports of a parent.
discover = partial(discover_exports, include_manifest=True)


def count_table(path: Path) -> dict[str, int]:
    with pq.ParquetFile(path, pre_buffer=False) as parquet:
        missing = set(VALUE_COLUMNS) - set(parquet.schema_arrow.names)
        if missing:
            raise ValueError(f"{path.name}: missing value columns {sorted(missing)}")
        rows = typed = multi = 0
        for batch in parquet.iter_batches(batch_size=65536, columns=list(VALUE_COLUMNS), use_threads=False):
            populated, overlap = value_masks(batch, with_overlap=True)
            rows += batch.num_rows
            typed += pc.sum(populated).as_py() or 0
            multi += pc.sum(overlap).as_py() or 0
        if rows != parquet.metadata.num_rows:
            raise ValueError(f"{path.name}: scanned rows disagree with footer")
    return {"rows": rows, "typed_rows": typed, "untyped_rows": rows - typed, "multi_value_rows": multi}


def count_export(directory: Path) -> dict[str, dict[str, int]]:
    if not is_file(directory / "manifest.json"):
        raise ValueError(f"{directory}: no manifest.json -- not a finished export")
    load_manifest(directory)
    result = {"fields": count_table(directory / "fields.parquet")}
    checkpoint = directory / "checkpoint_fields.parquet"
    if path_exists(checkpoint):
        result["checkpoint_fields"] = count_table(checkpoint)
    return result


def summarize(exports: list[Path], jobs: int) -> dict:
    if jobs < 1 or jobs > MAX_JOBS:
        raise ValueError(f"jobs must be between 1 and {MAX_JOBS}")
    totals = {name: {"exports_with_table": 0, "rows": 0, "typed_rows": 0,
                     "untyped_rows": 0, "multi_value_rows": 0} for name in TABLES}
    errors = []
    successful = 0
    pool = ThreadPoolExecutor(max_workers=jobs)
    try:
        pending = {pool.submit(count_export, p): p for p in exports}
        for future in as_completed(pending):
            try:
                measured = future.result()
            except (OSError, ValueError, pa.ArrowException) as exc:
                errors.append({"export": str(pending[future]), "error": str(exc)})
                continue
            successful += 1
            for name, counts in measured.items():
                totals[name]["exports_with_table"] += 1
                for key, value in counts.items():
                    totals[name][key] += value
    finally:
        # An unexpected failure or Ctrl+C must not run the queued scans first.
        pool.shutdown(wait=True, cancel_futures=True)
    for counts in totals.values():
        counts["typed_fraction"] = counts["typed_rows"] / counts["rows"] if counts["rows"] else None
    return {"schema_version": 1, "complete": not errors, "export_count": len(exports), "successful_exports": successful,
            "denominator": "physical field rows in successfully read export directories",
            "interpretation": "non-null typed values, not semantic verification, raw preservation, or framing coverage",
            "tables": totals, "errors": sorted(errors, key=lambda e: e["export"])}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", type=Path, nargs="+")
    parser.add_argument("--jobs", type=int, default=4,
                        help=f"parallel export scanners (1..{MAX_JOBS})")
    args = parser.parse_args(argv)
    try:
        skipped: list[Path] = []
        report = summarize(discover(args.inputs, skipped), args.jobs)
        report["skipped_generated_dirs"] = skipped_report(skipped)
        print(json.dumps(report, indent=2, allow_nan=False))
    except (OSError, ValueError) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 2
    return 0 if report["complete"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
