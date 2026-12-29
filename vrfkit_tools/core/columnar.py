"""Lazy access to optional Parquet data for local export checks."""

from __future__ import annotations

from collections.abc import Callable, Iterator, Sequence
from contextlib import contextmanager
from pathlib import Path
from typing import Any

from . import atomic_io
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
            yield from batch.to_pylist()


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
                data = batch.take(offsets).to_pylist()
                for local, row in zip(offsets.to_pylist(), data, strict=True):
                    yield start + local, row
            start += len(batch)
