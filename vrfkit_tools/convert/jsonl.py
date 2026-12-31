"""Stream flat Parquet data with a reversible UTF-8 JSONL schema and row envelope."""
from __future__ import annotations

import json
import math
import sys
from binascii import hexlify
from collections.abc import Sequence
from json.encoder import encode_basestring
from pathlib import Path
from typing import TypedDict

from ..parquet import arrow_json
from ..parquet._io import PathArg, check_cancel, check_path, generation, require_file, staging
from ..wire import InputError

FORMAT = "vrfkit.parquet-jsonl"
FORMAT_VERSION = 1
DEFAULT_BATCH_SIZE = 4096
WRITE_BLOCK_ROWS = 2048
_ENCODER = json.JSONEncoder(ensure_ascii=False, allow_nan=False, separators=(",", ":"))


class JsonlResult(TypedDict):
    rows: int
    columns: int
    table: str


def table_path(root: Path, table: str) -> Path:
    if not isinstance(table, str) or not table or any(ch in table for ch in "/\\:\0"):
        raise InputError("expected a direct table name")
    name = table if table.endswith(".parquet") else table + ".parquet"
    if name in (".parquet", "..parquet") or Path(name).name != name:
        raise InputError("invalid table name")
    result = root / name
    require_file(result)
    return result


def encoding_for(kind) -> str:
    import pyarrow as pa

    if pa.types.is_dictionary(kind):
        return encoding_for(kind.value_type)
    if pa.types.is_integer(kind):
        return "json_integer"
    if pa.types.is_floating(kind):
        return "json_number_finite"
    if pa.types.is_string(kind) or pa.types.is_large_string(kind):
        return "json_string"
    if pa.types.is_binary(kind) or pa.types.is_large_binary(kind) or pa.types.is_fixed_size_binary(kind):
        return "hex"
    if pa.types.is_boolean(kind):
        return "json_boolean"
    if pa.types.is_null(kind):
        return "json_null"
    raise InputError(f"unsupported selected Arrow type: {kind}")


def selected_fields(schema, columns):
    if isinstance(columns, (str, bytes)):
        raise InputError("expected a sequence of column names")
    names = schema.names if columns is None else list(columns)
    if not names or any(not isinstance(k, str) for k in names) or len(names) != len(set(names)):
        raise InputError("expected one or more unique column names")
    fields = []
    for name in names:
        index = schema.get_field_index(name)
        if index < 0:
            raise InputError(f"selected column is missing or ambiguous: {name}")
        fields.append(schema[index])
    return fields


def check_finite(batch, names, encodings, first_row):
    import pyarrow as pa
    import pyarrow.compute as pc

    errors = []
    for i, encoding in enumerate(encodings):
        if encoding != "json_number_finite":
            continue
        values = batch.column(i)
        if pa.types.is_dictionary(values.type):
            values = values.dictionary_decode()
        try:
            index = pc.index(pc.is_finite(values), False).as_py()
        except pa.ArrowNotImplementedError:
            index = next((j for j, v in enumerate(values.to_pylist()) if v is not None and not math.isfinite(v)), -1)
        if index >= 0:
            errors.append((index, i))
    if errors:
        offset, col = min(errors)
        raise InputError(f"non-finite number at row {first_row + offset}, column {names[col]}")


def _binary(column):
    """One span expansion per block, including arbitrary-offset slices and nulls."""
    import numpy as np
    import pyarrow as pa
    import pyarrow.compute as pc

    if pa.types.is_fixed_size_binary(column.type):
        width = column.type.byte_width
        first = column.offset * width
        end = first + width * len(column)
        output = np.arange(len(column) + 1, dtype=np.int64) * (width * 2)
    else:
        visible = arrow_json.offsets(column)
        first, end = int(visible[0]), int(visible[-1])
        output = (visible.astype(np.int64) - first) * 2
    data = hexlify(memoryview(column.buffers()[-1])[first:end])
    valid = column.is_valid().buffers()[1] if column.null_count else None
    kind = pa.large_string()
    tokens = pa.Array.from_buffers(kind, len(column), [valid, pa.py_buffer(output), pa.py_buffer(data)])
    quote = pa.scalar('"', kind)
    return pc.binary_join_element_wise(quote, tokens, quote, pa.scalar("", kind))


def column_fragments(column, encoding, text_type=None):
    import pyarrow as pa

    text = text_type or pa.large_string()
    if encoding == "json_string":
        # Escape only referenced words. Re-encoding their strings as a second
        # dictionary is redundant, including when different keys alias a word.
        if pa.types.is_dictionary(column.type):
            active = column.indices.dictionary_encode()
            words = column.dictionary.take(active.dictionary)
        else:
            active = column.dictionary_encode()
            words = active.dictionary
        escaped = [None if v is None else encode_basestring(v) for v in words.to_pylist()]
        return pa.array(escaped, type=text).take(active.indices)
    if pa.types.is_dictionary(column.type):
        # Filter unused words before escaping, so an unused NaN cannot fail the block.
        active = column.indices.dictionary_encode()
        subset = column.dictionary.take(active.dictionary)
        return column_fragments(subset, encoding, text).take(active.indices)
    if encoding == "json_null":
        return pa.nulls(len(column), text)
    if encoding == "hex":
        return _binary(column).cast(text)
    if encoding == "json_number_finite":
        if column.type == pa.float16():
            return pa.array([None if v is None else _ENCODER.encode(v) for v in column.to_pylist()], type=text)
        encode = arrow_json.float32_tokens if column.type == pa.float32() else arrow_json.float64_tokens
        tokens, indices = encode(column, repr, text_type=text)
        return tokens.take(indices)
    if encoding in ("json_boolean", "json_integer"):
        return column.cast(text)
    raise InputError("invalid scalar encoding")


def _fragments(batch, encodings, text_type, grids):
    import pyarrow as pa

    columns = batch.columns
    result = [None] * len(columns)
    pools = {}
    for i, part in enumerate(columns):
        if part.type == pa.float32():
            pools.setdefault(grids.get(batch.schema.names[i]), []).append(i)
        else:
            result[i] = column_fragments(part, encodings[i], text_type)
    for grid, indices in pools.items():
        for start in range(0, len(indices), 8):
            group = indices[start:start + 8]
            joined = pa.concat_arrays([columns[i] for i in group])
            words, keys = arrow_json.float32_tokens(joined, repr, text_type=text_type, grid=grid)
            tokens = words.take(keys)
            for offset, index in enumerate(group):
                result[index] = tokens.slice(offset * len(batch), len(batch))
    return result


def _stream(reader, name, handle, columns, batch_size):
    import pyarrow as pa

    fields = selected_fields(reader.schema_arrow, columns)
    selected = pa.schema(fields)
    encodings = [encoding_for(f.type) for f in fields]
    metadata = [dict(name=f.name, arrow_type=str(f.type), nullable=f.nullable, encoding=k)
                for f, k in zip(fields, encodings, strict=True)]
    total = reader.metadata.num_rows
    header = dict(type="schema", format=FORMAT, version=FORMAT_VERSION, table=name, rows=total, columns=metadata)
    parts = [("," if i else '{"type":"row","values":{') + _ENCODER.encode(f.name) + ":" for i, f in enumerate(fields)]
    parts.append("}}\n")
    numeric = set(encodings).isdisjoint({"hex", "json_string"})
    bound = (sum(len(p.encode()) for p in parts) + 32 * len(fields)) * WRITE_BLOCK_ROWS
    text_type = pa.string() if numeric and bound < 2**31 else pa.large_string()
    template = arrow_json.LineTemplate(parts, min(WRITE_BLOCK_ROWS, total, batch_size), text_type)
    grids = arrow_json.MOVEMENT_GRIDS if name == "movement.parquet" else {}
    handle.write((_ENCODER.encode(header) + "\n").encode())
    count = 0
    for batch in reader.iter_batches(columns=selected.names, batch_size=batch_size, use_threads=False):
        if not batch.schema.equals(selected):
            raise InputError("Parquet batch differs from the selected schema")
        check_finite(batch, selected.names, encodings, count)
        for pos in range(0, len(batch), WRITE_BLOCK_ROWS):
            check_cancel()
            block = batch.slice(pos, WRITE_BLOCK_ROWS)
            template.write(handle, _fragments(block, encodings, text_type, grids))
            del block
        count += len(batch)
        del batch
    if count != total:
        raise InputError("decoded row count differs from Parquet metadata")
    return dict(rows=count, columns=len(fields), table=name)


def export_jsonl(root: PathArg, *, out: PathArg | None = None, output: PathArg | None = None,
                 table: str = "fields", columns: Sequence[str] | None = None,
                 batch_size: int = DEFAULT_BATCH_SIZE) -> JsonlResult:
    """Publish an exact column projection without including the source directory in the header."""
    import pyarrow.parquet as pq

    if type(batch_size) is not int or not 0 < batch_size <= sys.maxsize:
        raise InputError("expected a positive batch_size within the platform limit")
    if (out is None) == (output is None):
        raise InputError("specify one JSONL destination")
    base = check_path(Path(root))
    path = table_path(base, table)
    before = generation(base, (path.name, "manifest.json"))

    def verify():
        if generation(base, before) != before:
            raise InputError("source table or manifest changed during JSONL export")

    with staging(base, out if out is not None else output, allow_hardlink=True, verify=verify) as (stage,):
        with pq.ParquetFile(path, pre_buffer=False) as reader, stage.open("xb") as handle:
            result = _stream(reader, path.name, handle, columns, batch_size)
    return result
