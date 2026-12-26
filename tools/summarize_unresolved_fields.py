"""Prioritize physical field rows whose typed overlay is wholly absent.

An inventory of raw/untyped wire rows, not a decoder or a semantic claim. A
row is untyped only when all four ``value_*`` columns are null (0, ``False``
and "" are typed); every ``*_bit_sum`` sums their declared ``bit_count``, not
payload values. Inputs are exports or parents of exports, read-only; the
output directory gets a summary and a deterministic JSON catalog, with main
and checkpoint entries apart because they are different decode paths.
"""
from __future__ import annotations

import argparse
from collections import defaultdict
from functools import partial
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import tempfile

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import atomic_write_json, console, staged_pair, strict_json_loads
from export_scan import FIELD_TABLES as TABLES, discover_exports, scan_field_exports, skipped_report
from wire_bits import (VALUE_COLUMNS, column_rows, require_projection, require_text_columns,
                       uint32_column, value_masks)


CATALOG_COLUMNS = ("group_path", "field_name", "compatible_checksum", "bit_count", "raw_bits")
REQUIRED_COLUMNS = CATALOG_COLUMNS + VALUE_COLUMNS
BATCH_SIZE = 65_536
GROUP_BUFFER_BYTES = 4 * 1024 * 1024
AGGREGATE_COLUMNS = (
    "row_count", "declared_bit_sum", "raw_present_rows", "preserved_raw_rows",
    "preserved_raw_bit_sum", "missing_raw_nonempty_rows", "missing_declared_bit_sum",
    "zero_bit_marker_rows", "wrong_raw_length_rows",
)
#: Each table's totals: row counts, then the untyped rows' aggregates.
TOTALS = ("physical_rows", "typed_rows", "untyped_rows", *(f"untyped_{name}" for name in AGGREGATE_COLUMNS[1:]))
#: A catalog key: text and checksum stored with an is-null flag, so a null
#: never collides with a literal "" or 0.
KEY_COLUMNS = {"table_name": "TEXT", "replay_build": "TEXT", "group_path": "TEXT", "group_is_null": "INTEGER",
               "field_name": "TEXT", "field_is_null": "INTEGER", "checksum_key": "INTEGER",
               "checksum_is_null": "INTEGER"}
GROUP_KEY = ", ".join(KEY_COLUMNS)
#: Adds a shard's or batch's aggregates to an existing catalog key.
MERGE_AGGREGATES = (f"ON CONFLICT({GROUP_KEY}) DO UPDATE SET "
                    + ", ".join(f"{name} = {name} + excluded.{name}" for name in AGGREGATE_COLUMNS))


#: Applies to every catalog entry: a key sums physical rows, not distinct facts.
RECURRENCE_NOTE = "physical occurrences are retained; this does not assert duplicate facts"


class InputError(ValueError):
    """An input cannot support an honest raw/untyped inventory."""


#: Export directories named directly, or the direct child exports of a parent.
discover = partial(discover_exports, include_manifest=True, error=InputError,
                   no_children="no direct child exports containing fields.parquet or manifest.json in")


def _build_and_manifest_sha(directory: Path) -> tuple[str, str]:
    path = directory / "manifest.json"
    try:
        raw = path.read_bytes()
        manifest = strict_json_loads(raw.decode("utf-8"))
        build = manifest["replay_build"]
    except (OSError, KeyError, TypeError, ValueError) as exc:
        raise InputError(f"{directory}: cannot read manifest replay_build: {exc}") from exc
    if not isinstance(build, str) or not build:
        raise InputError(f"{directory}: manifest replay_build must be a non-empty string")
    return build, hashlib.sha256(raw).hexdigest()


def _require_schema(parquet: pq.ParquetFile, path: Path) -> None:
    missing = set(REQUIRED_COLUMNS) - set(parquet.schema_arrow.names)
    if missing:
        raise InputError(f"{path}: missing required columns {sorted(missing)}")
    try:
        require_projection(parquet, REQUIRED_COLUMNS)
        require_text_columns(parquet.schema_arrow, "group_path", "field_name")
    except (KeyError, ValueError) as exc:
        raise InputError(f"{path}: {exc}") from exc
    bit_count = parquet.schema_arrow.field("bit_count")
    if bit_count.type != pa.uint32():
        raise InputError(f"{path}: bit_count must be uint32, got {bit_count.type}")
    raw = parquet.schema_arrow.field("raw_bits").type
    if pa.types.is_dictionary(raw):
        raw = raw.value_type
    if not (pa.types.is_binary(raw) or pa.types.is_large_binary(raw) or pa.types.is_fixed_size_binary(raw)):
        raise InputError(f"{path}: raw_bits must be binary, got {raw}")


def _scalar_sum(values: pa.Array | pa.ChunkedArray) -> int:
    return int(pc.sum(values).as_py() or 0)


def _text_key(value: str | None) -> tuple[str, int]:
    """Store nullable text without colliding with any literal text value."""
    return ("", 1) if value is None else (value, 0)


def _uint_key(value: int | None) -> tuple[int, int]:
    return (0, 1) if value is None else (value, 0)


def _upsert_groups(connection: sqlite3.Connection, table: str, build: str, grouped: pa.Table) -> None:
    connection.executemany(
        f"""INSERT INTO groups({GROUP_KEY}, {', '.join(AGGREGATE_COLUMNS)})
            VALUES ({', '.join('?' * (len(KEY_COLUMNS) + len(AGGREGATE_COLUMNS)))}) {MERGE_AGGREGATES}""",
        ((table, build, *_text_key(path), *_text_key(field_name), *_uint_key(checksum), *values)
         for path, field_name, checksum, *values in column_rows(grouped)),
    )


def _group_untyped(filtered: pa.RecordBatch) -> pa.Table:
    """Group one batch, then release its byte windows and masks before writing to SQLite."""
    bits = filtered["bit_count"]
    raw = filtered["raw_bits"]
    if pa.types.is_dictionary(raw.type):
        raw = raw.dictionary_decode()
    # Widen before adding seven so UINT32_MAX does not wrap to an empty payload.
    wide = pc.cast(bits, pa.int64())
    expected = pc.divide_checked(pc.add(wide, 7), 8)
    length = pc.binary_length(raw)
    present = pc.is_valid(raw)
    zero = pa.scalar(0, bits.type)
    empty = pc.fill_null(pc.equal(length, 0), False)
    valid = pc.fill_null(pc.equal(length, expected), False)
    nonempty = pc.not_equal(bits, zero)
    missing = pc.and_(pc.invert(present), nonempty)
    preserved = pc.and_(valid, nonempty)
    keys = ["group_path", "field_name", "compatible_checksum"]
    # Arrow sums both Boolean and uint32 inputs into uint64.
    columns = pa.table({
        **{key: filtered[key] for key in keys},
        "bit_count": bits,
        "raw_present_rows": present,
        "preserved_raw_rows": preserved,
        "preserved_raw_bit_sum": pc.if_else(preserved, bits, zero),
        "missing_raw_nonempty_rows": missing,
        "missing_declared_bit_sum": pc.if_else(missing, bits, zero),
        "zero_bit_marker_rows": pc.and_(pc.invert(nonempty), pc.or_(pc.invert(present), empty)),
        "wrong_raw_length_rows": pc.and_(present, pc.invert(valid)),
    })
    grouped = columns.group_by(keys, use_threads=False).aggregate(
        [("bit_count", "count"), ("bit_count", "sum"), *((name, "sum") for name in AGGREGATE_COLUMNS[2:])]
    )
    return grouped.rename_columns([*keys, *AGGREGATE_COLUMNS])


def _group_batches(parquet, path, table, totals):
    """Fold repeated keys in a bounded buffer before the per-export SQLite merge."""
    pending, size = [], 0
    for batch in parquet.iter_batches(batch_size=BATCH_SIZE, columns=list(REQUIRED_COLUMNS), use_threads=False):
        totals["physical_rows"] += batch.num_rows
        if batch.column("bit_count").null_count:
            raise InputError(f"{path}: bit_count contains null values")
        uint32_column(batch["compatible_checksum"], "compatible_checksum", table)
        typed, _ = value_masks(batch)
        untyped = pc.invert(typed)
        count = _scalar_sum(untyped)
        totals["typed_rows"] += batch.num_rows - count
        totals["untyped_rows"] += count
        if count:
            grouped = _group_untyped(batch.select(CATALOG_COLUMNS).filter(untyped))
            pending.append(grouped)
            size += grouped.nbytes
            if size >= GROUP_BUFFER_BYTES:
                yield _fold(pending)
                pending, size = [], 0
    if pending:
        yield _fold(pending)


def _fold(pending):
    if len(pending) == 1:
        return pending[0]
    groups = pa.concat_tables(pending)
    # Separate row groups can assign different indices to the same label.
    keys = CATALOG_COLUMNS[:3]
    for i, name in enumerate(keys):
        if pa.types.is_dictionary(groups[name].type):
            groups = groups.set_column(i, name, pc.dictionary_decode(groups[name]))
    merged = groups.group_by(list(keys), use_threads=False).aggregate(
        [(key, "sum") for key in AGGREGATE_COLUMNS])
    return merged.rename_columns(groups.column_names)


def _scan_table(connection: sqlite3.Connection, directory: Path, build: str, table: str) -> dict[str, int]:
    path = directory / f"{table}.parquet"
    with pq.ParquetFile(path, pre_buffer=False) as parquet:
        _require_schema(parquet, path)
        totals = dict.fromkeys(TOTALS, 0)
        for grouped in _group_batches(parquet, path, table, totals):
            for name in AGGREGATE_COLUMNS[1:]:
                totals[f"untyped_{name}"] += _scalar_sum(grouped[name])
            _upsert_groups(connection, table, build, grouped)
            del grouped
        if totals["physical_rows"] != parquet.metadata.num_rows:
            raise InputError(f"{path}: scanned rows disagree with Parquet footer")
    # Empty tables historically record only the physical row count.
    return totals if totals["physical_rows"] else {"physical_rows": 0}


def _database(connection: sqlite3.Connection) -> None:
    # Bound the page cache and let sort/index pages spill to SQLite temp files.
    connection.execute("PRAGMA cache_size = -32768")
    connection.execute("PRAGMA temp_store = FILE")
    key = ", ".join(f"{name} {kind} NOT NULL" for name, kind in KEY_COLUMNS.items())
    aggregates = ", ".join(f"{name} INTEGER NOT NULL" for name in AGGREGATE_COLUMNS)
    connection.executescript(
        f"""CREATE TABLE groups ({key}, {aggregates}, PRIMARY KEY({GROUP_KEY}));
            CREATE TABLE group_files (
                group_id INTEGER NOT NULL, export_id INTEGER NOT NULL,
                PRIMARY KEY(group_id, export_id)
            ) WITHOUT ROWID;"""
    )


def _catalog(connection: sqlite3.Connection, paths: list[str]) -> list[dict]:
    # The two integer IDs keep long paths and composite keys out of the
    # association table. Only decimal IDs cross the group_concat delimiter.
    rows = connection.execute(
        f"""SELECT g.*, ids FROM groups AS g JOIN (
                SELECT group_id, group_concat(export_id) AS ids FROM group_files GROUP BY group_id
            ) ON group_id = g.rowid
            ORDER BY preserved_raw_bit_sum DESC, preserved_raw_rows DESC, row_count DESC, {GROUP_KEY}"""
    )
    catalog = []
    for row in rows:
        key = dict(zip(KEY_COLUMNS, row))
        files = [paths[i] for i in sorted(map(int, row[-1].split(",")))]
        entry = {
            "table": key["table_name"], "replay_build": key["replay_build"],
            "group_path": None if key["group_is_null"] else key["group_path"],
            "field_name": None if key["field_is_null"] else key["field_name"],
            "compatible_checksum": None if key["checksum_is_null"] else key["checksum_key"],
            **dict(zip(AGGREGATE_COLUMNS, row[len(KEY_COLUMNS):])),
            "impacted_file_count": len(files), "impacted_export_ids": files,
        }
        entry["physical_untyped_rows"] = entry.pop("row_count")
        catalog.append(entry)
    return catalog


def _scan_export(directory: Path, before: dict, shard: Path) -> dict:
    """Scan one export into its own disk-backed shard, safe for a worker thread."""
    connection = sqlite3.connect(shard)
    try:
        _database(connection)
        build, manifest_sha = _build_and_manifest_sha(directory)
        export_id = str(directory.resolve())
        record = {"export_id": export_id, "path": export_id, "replay_build": build,
                  "manifest_sha256": manifest_sha, "tables": {}}
        for table in TABLES:
            info = before[f"{table}.parquet"]
            if info is None:
                if table == "fields":
                    raise InputError(f"{directory}: required fields.parquet is missing")
                record["tables"][table] = {"present": False}
                continue
            counts = _scan_table(connection, directory, build, table)
            record["tables"][table] = {"present": True, "parquet_size_bytes": info["size"],
                                       "physical_rows": counts["physical_rows"], "counts": counts}
        connection.commit()
        return record
    except sqlite3.Error as exc:
        raise InputError(str(exc)) from exc
    finally:
        connection.close()


def _merge_shard(connection: sqlite3.Connection, path: Path, index: int) -> None:
    alias = f"shard_{index}"
    connection.execute(f"ATTACH DATABASE ? AS {alias}", (str(path),))
    try:
        # Both schemas come from _database. Keep the rows in SQLite and end
        # the transaction before DETACH, even if one of the inserts fails.
        with connection:
            # WHERE disambiguates the upsert's ON from a join constraint.
            connection.execute(f"INSERT INTO groups SELECT * FROM {alias}.groups WHERE 1 {MERGE_AGGREGATES}")
            connection.execute(
                f"""INSERT OR IGNORE INTO group_files
                    SELECT g.rowid, ? FROM {alias}.groups AS shard JOIN groups AS g USING ({GROUP_KEY})""",
                (index,))
    finally:
        connection.execute(f"DETACH DATABASE {alias}")


def summarize(exports: list[Path], jobs: int = 1, top: int = 25) -> tuple[dict, list[dict]]:
    if jobs < 1 or jobs > 16:
        raise InputError("jobs must be between 1 and 16")
    if top < 1:
        raise InputError("top must be positive")
    totals = {name: defaultdict(int) for name in TABLES}
    provenance = []
    errors = []
    with tempfile.TemporaryDirectory(prefix="vrfkit-raw-priority-") as temp:
        shard_paths = [Path(temp) / f"shard-{index}.sqlite" for index in range(len(exports))]
        results = scan_field_exports(_scan_export, jobs, exports, shard_paths)
        paths = sorted({record["export_id"] for record, _ in results if record is not None})
        file_ids = {path: i for i, path in enumerate(paths)}
        connection = sqlite3.connect(Path(temp) / "aggregate.sqlite")
        try:
            _database(connection)
            for index, (record, error) in enumerate(results):
                if error is not None:
                    errors.append(error)
                    continue
                assert record is not None
                _merge_shard(connection, shard_paths[index], file_ids[record["export_id"]])
                provenance.append(record)
                for table, detail in record["tables"].items():
                    for key, value in detail.get("counts", {}).items():
                        totals[table][key] += value
            connection.commit()
            catalog = _catalog(connection, paths)
        finally:
            connection.close()
    table_summary = {}
    for table in TABLES:
        counts = {name: 0 for name in TOTALS} | totals[table]
        counts["untyped_fraction"] = counts["untyped_rows"] / counts["physical_rows"] if counts["physical_rows"] else None
        counts["catalog_keys"] = sum(item["table"] == table for item in catalog)
        table_summary[table] = counts
    report = {
        "schema_version": 2, "complete": not errors, "export_count": len(exports),
        "successful_exports": len(provenance), "failed_exports": len(errors),
        "classification": "untyped means all value_i64/value_f64/value_bool/value_str are null; declared bits and preserved raw payload are separate, and raw equality is never used as a fact",
        "movement_marker_note": "Current stream.rs routes successfully decoded MOVEMENT_RPC batches into movement.parquet and leaves their fields raw_bits null; this explains one observed class only and does not excuse other missing raw payloads.",
        "nested_raw_parent_caveat": "a raw parent payload can contain nested structure; a catalog key prioritizes preserved wire rows and does not prove that the parent is one unresolved semantic field",
        "duplicate_state": "physical row occurrences are summed exactly; recurrence and impacted files are reported separately and do not deduplicate or assert duplicate game facts",
        "recurrence_note": RECURRENCE_NOTE,
        "tables": table_summary, "top_preserved_raw": catalog[:top],
        "top_missing_declared_bits": sorted(catalog, key=lambda item: (-item["missing_declared_bit_sum"], -item["missing_raw_nonempty_rows"], item["table"], item["replay_build"], item["group_path"] or "", item["field_name"] or ""))[:top],
        "errors": sorted(errors, key=lambda item: item["export"]),
        "provenance": sorted(provenance, key=lambda item: item["export_id"]),
    }
    return report, catalog


def _write_json(path: Path, document: object) -> None:
    atomic_write_json(path, document, indent=2, sort_keys=True, ensure_ascii=True, allow_nan=False)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", nargs="+", type=Path)
    parser.add_argument("--output-dir", required=True, type=Path)
    parser.add_argument("--top", type=int, default=25)
    parser.add_argument("--jobs", type=int, default=4, help="parallel export scanners (1..16), each with a bounded SQLite shard")
    args = parser.parse_args(argv)
    try:
        skipped: list[Path] = []
        exports = discover(args.inputs, skipped)
        output = args.output_dir.resolve()
        if any(output.is_relative_to(directory.resolve()) for directory in exports):
            raise InputError("output directory must be outside the input exports")
        report, catalog = summarize(exports, args.jobs, args.top)
        report["skipped_generated_dirs"] = skipped_report(skipped)
        with staged_pair(output / "raw_untyped_summary.json", output / "raw_untyped_catalog.json",
                         label="summary") as (summary, entries):
            _write_json(summary, report)
            _write_json(entries, {"schema_version": 2, "recurrence_note": RECURRENCE_NOTE,
                                  "entries": catalog})
        print(json.dumps({"complete": report["complete"],
                          "summary": str(args.output_dir / "raw_untyped_summary.json"),
                          "catalog": str(args.output_dir / "raw_untyped_catalog.json")}, sort_keys=True))
    except (OSError, sqlite3.Error, ValueError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 2
    return 0 if report["complete"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
