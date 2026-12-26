"""Stream an existing vrfkit Parquet table to an atomic, self-describing JSONL file.

The first line describes the selected columns and encodings; subsequent lines
carry rows without interpreting game semantics. See docs/JSONL.md.
"""

from __future__ import annotations

import argparse
from binascii import hexlify
import json
import math
import sys
from pathlib import Path

import numpy as np
import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

import arrow_json
import atomic_io

DEFAULT_BATCH_SIZE = 4_096
#: Rows encoded into one Arrow buffer even on a larger user-selected batch.
WRITE_BLOCK_ROWS = 2_048
#: Share at most one movement row's eight floats per dictionary.
FLOAT_GROUP_SIZE = 8
#: A joined block can exceed a 32-bit offset even when each input fits.
_TEXT = pa.large_string()
_EMPTY = pa.scalar("", type=_TEXT)
_QUOTE = pa.scalar('"', type=_TEXT)
#: Strict JSON, UTF-8: one encoder for the whole file, not one per `json.dumps`.
_ENCODER = json.JSONEncoder(ensure_ascii=False, allow_nan=False, separators=(",", ":"))
FORMAT = "vrfkit.parquet-jsonl"
FORMAT_VERSION = 1
# vrf-container/src/limits.rs: FILE_MAGIC, serialized little-endian.
REPLAY_MAGIC = bytes.fromhex("dd ef f4 43")


def positive_integer(value: str) -> int:
    """An argparse row-count option, never zero or negative."""
    try:
        count = int(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("must be a positive integer") from exc
    if not 0 < count <= sys.maxsize:
        raise argparse.ArgumentTypeError("must be a positive integer no larger than sys.maxsize")
    return count


def table_path(export: Path, table: str) -> Path:
    """Select one direct child Parquet file, without accepting path traversal."""
    if not table or any(char in table for char in ("/", "\\", ":", "\x00")):
        raise ValueError("table must be a name within the export directory")
    name = table if table.endswith(".parquet") else table + ".parquet"
    if name in (".parquet", "..parquet") or Path(name).name != name:
        raise ValueError("table must be a name within the export directory")
    source = export / name
    if not source.is_file():
        raise ValueError("selected Parquet table does not exist")
    return source


def _generation(source: Path):
    manifest = source.with_name("manifest.json")
    return (atomic_io.file_stamp(source),
            atomic_io.file_stamp(manifest) if atomic_io.path_exists(manifest) else None)


def _replay_paths(export: Path):
    replay = atomic_io.load_manifest(export).get("source_file")
    if replay is not None:
        if not isinstance(replay, str) or not replay:
            raise ValueError("manifest source_file must be a nonempty string")
        path = Path(replay)
        yield path
        if not path.is_absolute():
            # The CLI retained the input spelling without its working directory.
            yield export / path


def protect_inputs(export: Path, source: Path, output: Path, replays=None) -> None:
    """Protect export tables, the manifest, known replay paths and this tool."""
    if replays is None:
        replays = _replay_paths(export) if atomic_io.path_exists(export / "manifest.json") else ()
    protected = [source, Path(__file__), Path(atomic_io.__file__), Path(arrow_json.__file__),
                 *replays, *atomic_io.protected_tables(export)]
    try:
        atomic_io.refuse_input_path(output, protected)
    except ValueError as exc:
        raise ValueError("output aliases a protected input or implementation file") from exc
    except OSError as exc:
        # A denied replay path can include private identifiers from the manifest.
        raise ValueError("cannot check a protected input path") from exc
    resolved = atomic_io.require_regular_output(output)
    if resolved.suffix.lower() in (".vrf", ".replay"):
        raise ValueError("output must not be a replay path")
    if atomic_io.is_file(resolved):
        with resolved.open("rb") as existing:
            if existing.read(4) == REPLAY_MAGIC:
                raise ValueError("output contains a replay header")


def encoding_for(data_type: pa.DataType) -> str:
    """Only known flat scalar types receive an explicit, reversible encoding."""
    if pa.types.is_dictionary(data_type):
        return encoding_for(data_type.value_type)
    if pa.types.is_null(data_type):
        return "json_null"
    if pa.types.is_boolean(data_type):
        return "json_boolean"
    if pa.types.is_integer(data_type):
        return "json_integer"
    if pa.types.is_floating(data_type):
        return "json_number_finite"
    if pa.types.is_string(data_type) or pa.types.is_large_string(data_type):
        return "json_string"
    if (pa.types.is_binary(data_type) or pa.types.is_large_binary(data_type)
            or pa.types.is_fixed_size_binary(data_type)):
        return "hex"
    raise ValueError(f"unsupported selected Arrow type: {data_type}")


def selected_fields(schema: pa.Schema, columns: list[str] | None) -> list[pa.Field]:
    """Reject ambiguous or missing names instead of silently dropping data."""
    names = schema.names if columns is None else columns
    if not names:
        raise ValueError("select at least one column")
    if len(names) != len(set(names)):
        raise ValueError("selected column names must be unique")
    fields = []
    for name in names:
        index = schema.get_field_index(name)
        if index < 0:
            raise ValueError(f"selected column is missing or ambiguous: {name}")
        fields.append(schema.field(index))
    return fields


def check_finite(batch: pa.RecordBatch, names, encodings, first_row: int) -> None:
    """Find the first bad value in row-major order, including on a tie."""
    first = None
    for index, encoding in enumerate(encodings):
        if encoding != "json_number_finite":
            continue
        column = batch.column(index)
        if pa.types.is_dictionary(column.type):
            # An unreferenced non-finite dictionary entry is not a table value.
            column = column.dictionary_decode()
        try:
            offset = pc.index(pc.is_finite(column), False).as_py()
        except pa.ArrowNotImplementedError:
            # Some Arrow versions have no half-float predicate.
            offset = next((i for i, x in enumerate(column.to_pylist())
                           if x is not None and not math.isfinite(x)), -1)
        if offset >= 0 and (first is None or offset < first[0]):
            first = offset, names[index]
    if first is not None:
        offset, name = first
        raise ValueError(f"non-finite number at row {first_row + offset}, column {name}")


def _hex_tokens(column: pa.Array) -> pa.Array:
    """Hex-encode the whole data span once. Every byte becomes two ASCII bytes."""
    if pa.types.is_fixed_size_binary(column.type):
        width = column.type.byte_width
        start = column.offset * width
        stop = start + len(column) * width
        offsets = np.arange(len(column) + 1, dtype=np.int64) * (2 * width)
    else:
        offsets = arrow_json.offsets(column).astype(np.int64)
        start, stop = int(offsets[0]), int(offsets[-1])
        offsets -= start
        offsets *= 2
    data = hexlify(memoryview(column.buffers()[-1])[start:stop])
    # is_valid() also rebases the bitmap when the slice starts mid-byte.
    validity = column.is_valid().buffers()[1] if column.null_count else None
    digits = pa.Array.from_buffers(_TEXT, len(column),
                                   [validity, pa.py_buffer(offsets), pa.py_buffer(data)])
    return pc.binary_join_element_wise(_QUOTE, digits, _QUOTE, _EMPTY)


def _block_text_type(parts, encodings):
    """Use 32-bit offsets only when every joined line has a fixed byte bound."""
    fixed = {"json_integer", "json_number_finite", "json_boolean", "json_null"}
    if not fixed.issuperset(encodings):
        return _TEXT
    # 32 bytes covers every finite Python float, 64-bit integer, bool and null.
    row_bytes = sum(len(s.encode("utf-8")) for s in parts) + 32 * len(encodings)
    return pa.string() if row_bytes * WRITE_BLOCK_ROWS < 1 << 31 else _TEXT


def _json_tokens(column: pa.Array, text_type=_TEXT) -> pa.Array:
    """Encode distinct text and native half floats with Python's JSON rules."""
    return pa.array([None if v is None else _ENCODER.encode(v)
                     for v in column.to_pylist()], type=text_type)


def column_fragments(column: pa.Array, encoding: str, text_type=_TEXT) -> pa.Array:
    """JSON scalar tokens. The final join supplies the literal null for missing cells."""
    if pa.types.is_dictionary(column.type):
        # A Parquet dictionary can span many batches. Only escape values
        # actually used here, once per distinct index in this block.
        used = column.indices.dictionary_encode()
        words = column.dictionary.take(used.dictionary)
        tokens = (_json_tokens(words) if encoding == "json_string"
                  else column_fragments(words, encoding, text_type))
        return tokens.take(used.indices)
    if encoding == "json_string":
        # Plain UTF-8 in Arrow can still repeat for thousands of rows.
        # Quote the distinct text once, as for dictionary columns.
        words = column.dictionary_encode()
        return _json_tokens(words.dictionary).take(words.indices)
    if encoding in ("json_integer", "json_boolean"):
        return pc.cast(column, text_type)
    if column.type == pa.float16():
        # On older Arrow, half floats reach the strict JSON encoder as
        # NumPy scalars. Keep its refusal instead of silently widening them.
        return _json_tokens(column, text_type)
    if encoding == "json_number_finite":
        if column.type == pa.float32():
            tokens, indices = arrow_json.float32_tokens(column, repr, text_type=text_type)
        else:
            tokens, indices = arrow_json.float64_tokens(column, repr, text_type=text_type)
        return tokens.take(indices)
    if encoding == "hex":
        return _hex_tokens(column)
    if encoding == "json_null":
        return pa.nulls(len(column), type=text_type)
    raise ValueError(f"unsupported encoding: {encoding}")


def write_block(handle, batch, template, encodings, float_groups) -> None:
    """Join rows directly in Arrow and write the contiguous UTF-8 data once."""
    columns = batch.columns
    shared = {}
    text_type = template.text_type
    for grid, group in float_groups:
        # Coordinates and angles often repeat. Format each bit pattern
        # once for the group, retaining just slices of the joined text.
        joined = pa.concat_arrays([columns[i] for i in group]) if len(group) > 1 else columns[group[0]]
        tokens, indices = arrow_json.float32_tokens(joined, repr, text_type=text_type, grid=grid)
        text = tokens.take(indices)
        for offset, i in enumerate(group):
            shared[i] = text.slice(offset * batch.num_rows, batch.num_rows)

    tokens = [shared[i] if i in shared else column_fragments(column, encoding, text_type)
              for i, (column, encoding) in enumerate(zip(columns, encodings, strict=True))]
    template.write(handle, tokens)


def export_jsonl(export: Path, output: Path, *, table: str = "fields",
                 columns: list[str] | None = None,
                 batch_size: int = DEFAULT_BATCH_SIZE) -> dict:
    """Publish selected rows atomically; retain one Arrow batch and encoded block.

    The batch size bounds row counts, not bytes or Parquet decoder metadata.
    Unsupported types or non-finite floating values fail without replacing a
    previous output. No table values or original replay paths are printed.
    """
    if type(batch_size) is not int or not 0 < batch_size <= sys.maxsize:
        raise ValueError("batch_size must be a positive integer no larger than sys.maxsize")
    export, output = Path(export), Path(output)
    source = table_path(export, table)
    before = _generation(source)
    replays = tuple(_replay_paths(export)) if before[1] else ()
    protect_inputs(export, source, output, replays)
    with pq.ParquetFile(source, pre_buffer=False) as parquet:
        fields = selected_fields(parquet.schema_arrow, columns)
        schema = pa.schema(fields)
        names = schema.names
        encodings = [encoding_for(field.type) for field in fields]
        grids = arrow_json.MOVEMENT_GRIDS if source.name == "movement.parquet" else {}
        by_grid = {}
        for i, field in enumerate(fields):
            if field.type == pa.float32():
                by_grid.setdefault(grids.get(field.name), []).append(i)
        float_groups = [(grid, items[i:i + FLOAT_GROUP_SIZE]) for grid, items in by_grid.items()
                        for i in range(0, len(items), FLOAT_GROUP_SIZE)]
        expected_rows = parquet.metadata.num_rows
        header = {
            "type": "schema", "format": FORMAT, "version": FORMAT_VERSION,
            "table": source.name, "rows": expected_rows,
            "columns": [
                {"name": field.name, "arrow_type": str(field.type),
                 "nullable": field.nullable, "encoding": encoding}
                for field, encoding in zip(fields, encodings)
            ],
        }
        rows = 0
        encode = _ENCODER.encode
        parts = [('{"type":"row","values":{' if i == 0 else ",") + encode(name) + ":"
                 for i, name in enumerate(names)]
        parts.append("}}\n")
        template = arrow_json.LineTemplate(parts, min(WRITE_BLOCK_ROWS, batch_size, expected_rows),
                                           _block_text_type(parts, encodings))

        def write(handle):
            nonlocal rows
            handle.write((encode(header) + "\n").encode("utf-8"))
            for batch in parquet.iter_batches(batch_size=batch_size, columns=names,
                                              use_threads=False):
                # Arrow column projection can include a name prefix. Verify
                # the exact selected flat schema rather than exporting extras.
                if not batch.schema.equals(schema):
                    raise ValueError("Parquet batch columns differ from the selected schema")
                check_finite(batch, names, encodings, rows)
                for start in range(0, batch.num_rows, WRITE_BLOCK_ROWS):
                    write_block(handle, batch.slice(start, WRITE_BLOCK_ROWS),
                                template, encodings, float_groups)
                rows += batch.num_rows
                del batch
            if rows != expected_rows:
                raise ValueError("decoded row count differs from Parquet metadata")

            if _generation(source) != before:
                raise ValueError("source table or manifest changed during JSONL export")
            protect_inputs(export, source, output, replays)

        atomic_io.atomic_write_file(output, write)
    return {"rows": rows, "columns": len(names), "table": source.name}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export", required=True, type=Path, help="source export directory")
    parser.add_argument("--out", required=True, type=Path, help="atomic JSONL destination")
    parser.add_argument("--table", default="fields", help="existing table name, with or without .parquet")
    parser.add_argument("--columns", nargs="+", help="exact column names, in output order")
    parser.add_argument("--batch-size", type=positive_integer, default=DEFAULT_BATCH_SIZE,
                        help=f"maximum rows per Arrow batch (default: {DEFAULT_BATCH_SIZE})")
    args = parser.parse_args(argv)
    try:
        result = export_jsonl(args.export, args.out, table=args.table,
                              columns=args.columns, batch_size=args.batch_size)
    except (OSError, ValueError, TypeError, pa.ArrowException) as exc:
        atomic_io.console(f"FAILED: {exc}", file=sys.stderr)
        return 1
    print(f"OK: {result['rows']} rows, {result['columns']} columns")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
