"""Lazy access to optional Parquet data for local export checks."""

from __future__ import annotations

import sys
from collections.abc import Callable, Iterator, Sequence
from contextlib import contextmanager
from itertools import repeat
from pathlib import Path
from typing import Any

from .errors import InvalidInput, MissingDependency, require
from .json_io import PathArg


def parquet() -> Any:
    try:
        import pyarrow.parquet as pq
    except ImportError:
        raise MissingDependency from None
    return pq


@contextmanager
def table(source: PathArg, *, required: Sequence[str] = ()) -> Iterator[Any]:
    from . import atomic_io

    path = Path(source)
    require(atomic_io.is_file(path) and not atomic_io.is_link(path), "expected regular table")
    reader = parquet()
    from pyarrow import ArrowException

    try:
        with reader.ParquetFile(path, pre_buffer=False) as file:
            names = file.schema_arrow.names
            require(
                len(set(names)) == len(names) and set(required) <= set(names), "missing or ambiguous columns"
            )
            yield file
    except ArrowException:
        raise InvalidInput("unreadable columnar data") from None


_INTEGER_FORMAT = {8: "b", 16: "h", 32: "i", 64: "q"}


def column_values(column: Any) -> list:
    """Reuse immutable strings when the same dictionary entry occurs in many rows."""
    import pyarrow as pa

    size = len(column)
    if column.null_count == size:
        return [None] * size
    if isinstance(column, pa.ChunkedArray):
        # A table can retain different string dictionaries per row group.
        result = []
        for chunk in column.iterchunks():
            result.extend(column_values(chunk))
        return result
    kind = column.type
    if not column.null_count and sys.byteorder == "little" and pa.types.is_integer(kind):
        # Read only the visible range of the fixed-width buffer. Going via
        # a floating array would round large uint64 values around nulls.
        fmt = _INTEGER_FORMAT[kind.bit_width]
        if pa.types.is_unsigned_integer(kind):
            fmt = fmt.upper()
        width = kind.bit_width // 8
        start = width * column.offset
        data = memoryview(column.buffers()[1])[start:start + width * size]
        return data.cast(fmt).tolist()
    if pa.types.is_dictionary(kind):
        if size - column.null_count >= 64 and kind.value_type in (pa.string(), pa.large_string()):
            # A selection retains the whole source dictionary. Decode only the
            # referenced words and share their immutable strings across rows.
            active = column.indices.dictionary_encode()
            words = column.dictionary.take(active.dictionary).to_pylist()
            indices = active.indices
            if indices.null_count:
                words.append(None)
                indices = indices.fill_null(-1)
            return list(map(words.__getitem__, column_values(indices)))
        return column.dictionary_decode().to_pylist()
    return column.to_pylist()


def batch_records(batch: Any) -> Iterator[dict]:
    """Yield projected rows in physical order, including empty projections."""
    columns = tuple(zip(batch.schema.names, map(column_values, batch.columns), strict=True))
    for index in range(len(batch)):
        yield {name: values[index] for name, values in columns}


def text_predicate(column: Any, predicate: Callable, *args: Any) -> Any:
    """Evaluate a text mask once per local dictionary word, preserving null indices."""
    import pyarrow as pa
    import pyarrow.compute as pc

    if isinstance(column, pa.DictionaryArray):
        return pc.take(predicate(column.dictionary, *args), column.indices)
    if pa.types.is_dictionary(column.type):
        column = column.cast(column.type.value_type)
    if pa.types.is_null(column.type):
        column = column.cast(pa.string())
    return predicate(column, *args)


def value_rows(file: Any, names: Sequence[str], *, optional: Sequence[str] = ()) -> Iterator[tuple]:
    """Project tuples from an open table, padding only absent optional columns."""
    available = set(file.schema_arrow.names)
    require(set(names) <= available | set(optional), "missing columns")
    columns = [key for key in names if key in available]
    for batch in file.iter_batches(columns=columns, use_threads=False):
        values = (column_values(batch[key]) if key in available else repeat(None, len(batch)) for key in names)
        yield from zip(*values, strict=True)


def records(
    source: PathArg,
    columns: Sequence[str] | None = None,
    *,
    optional: Sequence[str] = (),
    batch_size: int = 65536,
) -> Iterator[dict]:
    require(type(batch_size) is int and batch_size > 0)
    with table(source, required=columns or ()) as file:
        projection = None
        if columns is not None:
            projection = [*columns, *(key for key in optional if key in file.schema_arrow.names)]
        for batch in file.iter_batches(batch_size=batch_size, columns=projection, use_threads=False):
            yield from batch_records(batch)


def selected_rows(
    source: PathArg,
    columns: Sequence[str],
    *,
    choose: Callable[[Any, Any, Any], Any],
    text: Sequence[str] = (),
    batch_size: int = 16384,
) -> Iterator[tuple[int, dict]]:
    """Filter batches before allocating Python objects, preserving physical row numbers."""
    with table(source, required=columns) as file:
        import pyarrow as pa
        import pyarrow.compute as pc

        for name in text:
            kind = file.schema_arrow.field(name).type
            if pa.types.is_dictionary(kind):
                kind = kind.value_type
            require(kind in (pa.string(), pa.large_string(), pa.null()), "expected a text column")
        start = 0
        for batch in file.iter_batches(columns=list(columns), batch_size=batch_size, use_threads=False):
            mask = choose(batch, pa, pc)
            offsets = pc.indices_nonzero(mask)
            if len(offsets):
                data = batch_records(batch.take(offsets))
                for local, row in zip(offsets.to_pylist(), data, strict=True):
                    yield start + local, row
            start += len(batch)
