"""Single-file Arrow scans preserving physical ordinals across selections."""
from __future__ import annotations

import math
from collections.abc import Callable, Collection, Iterable, Iterator, Sequence
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..wire import CP_FIELDS, FIELDS, InputError, is_u32, require_u32_keys
from ._io import PathArg, check_cancel, check_path, exists, manifest, require_file

Numbered = tuple[int, dict]
Selector = Callable[[Any], Any]
TEXT_FIELDS = ("field_name", "group_path", "value_str", "checkpoint_id")


def require_projection(source, columns: Sequence[str]) -> None:
    names = source.schema_arrow.names
    if len(set(columns)) != len(columns):
        raise InputError("duplicate projection")
    for name in columns:
        if names.count(name) != 1:
            raise InputError(f"missing or ambiguous column {name}")


def require_text_columns(schema, *names: str) -> None:
    import pyarrow as pa

    for name in names:
        kind = schema.field(name).type
        if pa.types.is_dictionary(kind):
            kind = kind.value_type
        if kind not in (pa.string(), pa.large_string(), pa.null()):
            raise InputError(f"expected text column {name}")


@contextmanager
def projected_file(path: PathArg, columns: Sequence[str] | None = None, *, text_columns=()):
    import pyarrow.parquet as pq

    require_file(Path(path))
    with pq.ParquetFile(path, pre_buffer=False) as source:
        require_projection(source, source.schema_arrow.names if columns is None else columns)
        require_text_columns(source.schema_arrow, *text_columns)
        yield source


def read_parquet(path: PathArg, *, columns: Sequence[str] | None = None,
                 use_threads: bool = False, **options):
    import pyarrow.parquet as pq

    with projected_file(path, columns) as source:
        if not options:
            return source.read(columns=columns, use_threads=use_threads)
    with Path(path).open("rb") as stream:
        return pq.read_table(stream, columns=columns, use_threads=use_threads, pre_buffer=False, **options)


def plain(column):
    import pyarrow as pa

    return column.cast(column.type.value_type) if pa.types.is_dictionary(column.type) else column


def text_mask(batch, name: str, predicate: Callable, *args):
    """Evaluate a predicate once per local dictionary word, preserving null indices."""
    import pyarrow as pa
    import pyarrow.compute as pc

    require_text_columns(batch.schema, name)
    column = batch[name]
    if pa.types.is_dictionary(column.type) and isinstance(column, pa.DictionaryArray):
        found = predicate(column.dictionary, *args)
        return pc.take(found, column.indices)
    if pa.types.is_null(column.type):
        column = column.cast(pa.string())
    return predicate(plain(column), *args)


def match_labels(column: str, names: Iterable[str] = (), prefixes: Iterable[str] = (),
                 *, suffixes: Iterable[str] = ()) -> Selector:
    import pyarrow as pa
    import pyarrow.compute as pc

    keys = pa.array(sorted(set(names)), type=pa.string())
    start, end = tuple(prefixes), tuple(suffixes)

    def choose(values):
        mask = pc.is_in(values, value_set=keys.cast(values.type))
        for prefix in start:
            mask = pc.or_kleene(mask, pc.starts_with(values, prefix))
        for suffix in end:
            mask = pc.or_kleene(mask, pc.ends_with(values, suffix))
        return mask

    return lambda batch: text_mask(batch, column, choose)


def group_slots(groups, slots, *, suffixes=()) -> Selector:
    import pyarrow as pa
    import pyarrow.compute as pc

    labels = match_labels("group_path", groups, suffixes=suffixes)
    handles = pa.array(sorted(set(slots)), type=pa.uint32())

    def pick(batch):
        return pc.and_kleene(labels(batch), pc.is_in(batch["handle"], value_set=handles))

    return pick


def union(*masks: Selector) -> Selector:
    import pyarrow.compute as pc
    from functools import reduce

    return lambda batch: reduce(pc.or_kleene, (mask(batch) for mask in masks))


def _indices(batch, mask: Selector):
    import pyarrow as pa
    import pyarrow.compute as pc

    result = mask(batch)
    if not isinstance(result, (pa.Array, pa.ChunkedArray)) or result.type != pa.bool_() or len(result) != len(batch):
        raise InputError("invalid row selection")
    return pc.indices_nonzero(result)


def _records(batch) -> Iterator[dict]:
    names = batch.schema.names
    if not names:
        for _ in range(len(batch)):
            yield {}
        return
    columns = (plain(col).to_pylist() for col in batch.columns)
    for values in zip(*columns, strict=True):
        yield dict(zip(names, values, strict=True))


def rows(path: PathArg, columns: Sequence[str] | None = None, *, required: Sequence[str] | None = None,
         select: Selector | None = None, text: Sequence[str] = (), batch_size: int = 16384,
         window: tuple[str, int | None, int | None] | None = None) -> Iterator[Numbered]:
    """Project flat columns in the requested order, without partition discovery.

    Missing optional names stay absent in the result. The source always closes
    on iterator exhaustion or cancellation, including a failed mask.
    """
    import pyarrow.compute as pc

    if type(batch_size) is not int or batch_size < 1:
        raise InputError("invalid batch size")
    with projected_file(path) as source:
        names = source.schema_arrow.names
        wanted = names if columns is None else list(columns)
        require_projection(source, wanted if required is None else required)
        if len(wanted) != len(set(wanted)):
            raise InputError("duplicate column selection")
        projection = [name for name in wanted if name in names]
        require_text_columns(source.schema_arrow, *(name for name in text if name in names))
        if window:
            key, low, high = window
            require_projection(source, [key])
            if key not in projection:
                raise InputError("window column must be selected")
        base = 0
        for batch in source.iter_batches(columns=projection, use_threads=False, batch_size=batch_size):
            check_cancel()
            indices = None
            if window:
                key, low, high = window
                values = plain(batch[key])
                keep = pc.is_valid(values)
                if low is not None:
                    keep = pc.and_kleene(keep, pc.greater_equal(values, low))
                if high is not None:
                    keep = pc.and_kleene(keep, pc.less(values, high))
                if select:
                    more = select(batch)
                    if len(more) != len(batch):
                        raise InputError("invalid row selection")
                    keep = pc.and_kleene(keep, more)
                indices = pc.indices_nonzero(keep)
            elif select is not None:
                indices = _indices(batch, select)
            if indices is None:
                yield from enumerate(_records(batch), start=base)
            elif len(indices):
                chosen = batch.take(indices)
                for offset, row in zip(indices.to_pylist(), _records(chosen), strict=True):
                    yield base + offset, row
            base += len(batch)


def unique_names(pairs: Iterable[tuple[int, str | None]]) -> tuple[dict[int, str], set[int]]:
    result: dict[int, str] = {}
    conflicts: set[int] = set()
    for key, name in pairs:
        if not is_u32(key):
            raise InputError("invalid name registry key")
        if name and key not in conflicts and result.setdefault(key, name) != name:
            conflicts.add(key)
            del result[key]
    return result, conflicts


@dataclass(slots=True, frozen=True)
class Export:
    root: Path
    info: dict

    @classmethod
    def open(cls, root: PathArg, *, optional: bool = False) -> Export:
        base = check_path(Path(root))
        info = {} if optional and not exists(base / "manifest.json") else manifest(base)
        return cls(base, info)

    @property
    def build(self) -> str:
        label = self.info.get("replay_build")
        if not isinstance(label, str) or not label:
            raise InputError("missing replay build")
        return label

    def table(self, name: str) -> Path:
        if not name.isidentifier():
            raise InputError("invalid table name")
        return self.root / f"{name}.parquet"

    def has(self, name: str) -> bool:
        return exists(self.table(name))

    def records(self, name: str, columns=None, **options) -> Iterator[Numbered]:
        return rows(self.table(name), columns, **options)

    def fields(self, names: Iterable[str] = (), *, prefixes: Iterable[str] = (),
               groups: Iterable[str] = (), checkpoint: bool = False,
               columns=None, required=None, mask: Selector | None = None) -> Iterator[Numbered]:
        """Combine conservative probes with OR so conflicting labels are still evidence."""
        probes = []
        if names or prefixes:
            probes.append(match_labels("field_name", names, prefixes))
        if groups:
            probes.append(match_labels("group_path", groups))
        if mask is not None:
            probes.append(mask)
        if columns is None:
            columns = CP_FIELDS if checkpoint else FIELDS
        return self.records("checkpoint_fields" if checkpoint else "fields", columns,
                            required=required, select=union(*probes) if probes else None, text=TEXT_FIELDS)

    def events(self, groups: Collection[str] = (), columns=None, *, required=None) -> Iterator[Numbered]:
        return self.records("events", columns, required=required, text=("group", "payload_name"),
                            select=match_labels("group", groups) if groups else None)

    def registry(self, *, checkpoint: bool = False) -> dict:
        table = "checkpoint_net_guids" if checkpoint else "net_guids"
        required = ("net_guid", "path", "outer_net_guid")
        if checkpoint:
            required = ("checkpoint_index", *required)
        result = {}
        for i, row in self.records(table, required, text=("path",)):
            require_u32_keys(i, row, table, "net_guid")
            key = row["net_guid"]
            if checkpoint:
                require_u32_keys(i, row, table, "checkpoint_index")
                key = row["checkpoint_index"], key
            if key in result:
                raise InputError("duplicate NetGUID")
            if row["outer_net_guid"] is not None:
                require_u32_keys(i, row, table, "outer_net_guid")
            result[key] = row["path"], row["outer_net_guid"]
        return result

    def names(self, *, actors=False, predicate: Callable[[str], bool] | None = None,
              optional=False) -> tuple[dict[int, str], set[int]]:
        table, key, name = (("actors", "actor_net_guid", "class_path") if actors
                            else ("net_guids", "net_guid", "path"))
        if optional and not self.has(table):
            return {}, set()
        records = self.records(table, [key, name], text=(name,))
        return unique_names((r[key], r[name]) for _, r in records
                            if r[name] and (predicate is None or predicate(r[name])))


def schema(layout: str):
    """Construct a fixed Arrow schema only when a caller requests Parquet."""
    import pyarrow as pa

    types = {"u": pa.uint32(), "i": pa.int32(), "l": pa.int64(), "s": pa.string(),
             "f": pa.float32(), "d": pa.float64(), "b": pa.bool_(), "x": pa.binary(),
             "a": pa.uint8(), "h": pa.uint64(), "U": pa.list_(pa.uint32()), "I": pa.list_(pa.int32()),
             "L": pa.list_(pa.int64())}
    fields = []
    for item in layout.split():
        key, _, kind = item.partition(":")
        fields.append((key, types[kind or "u"]))
    return pa.schema(fields)


def _unchanged(value, projected) -> bool:
    if type(value) is not type(projected):
        return False
    if isinstance(value, list):
        return len(value) == len(projected) and all(map(_unchanged, value, projected))
    if isinstance(value, float) and not math.isfinite(value):
        return False
    return value == projected


def write_table(path: Path, records: Sequence[dict], layout: str, *, strict: bool = False) -> None:
    import pyarrow as pa
    import pyarrow.parquet as pq

    table = pa.Table.from_pylist(records, schema=schema(layout))
    if strict:
        # Arrow accepts some lossy conversions, including in nested integer lists.
        for name, column in zip(table.column_names, table.columns, strict=True):
            for row, stored in zip(records, column.to_pylist(), strict=True):
                if name not in row or not _unchanged(row[name], stored):
                    raise InputError(f"lossy projection of {name}")
    pq.write_table(table, path, compression="zstd")


def u32_column(batch, name, *, source="movement", nullable=False):
    """Allow different integer widths, preserving the coordinate's unsigned domain."""
    import pyarrow as pa
    import pyarrow.compute as pc

    column = plain(batch[name])
    if not nullable and column.null_count:
        raise InputError(f"missing {source} coordinates in {name!r}")
    if pa.types.is_integer(column.type) or pa.types.is_null(column.type):
        try:
            return pc.cast(column, pa.uint32())
        except pa.ArrowInvalid:
            pass
    raise InputError(f"{source}.parquet column {name!r} must contain uint32 values")


def pair_selector(keys, first="character_net_guid", second="timestamp", *, source="movement"):
    import pyarrow as pa
    import pyarrow.compute as pc

    scale = pa.scalar(1 << 32, pa.uint64())
    targets = pa.array(sorted({(a << 32) | b for a, b in keys}), pa.uint64())

    def probe(batch):
        a, b = (u32_column(batch, name, source=source) for name in (first, second))
        return pc.is_in(pc.add(pc.multiply(a, scale), b), value_set=targets)

    return probe


def selected_names(source: Export, guids, *, actors=False):
    """Distinguish a missing row from a recorded null or conflicting label."""
    import pyarrow as pa
    import pyarrow.compute as pc

    table, key, name = (("actors", "actor_net_guid", "class_path") if actors else ("net_guids", "net_guid", "path"))
    ids = pa.array(sorted(guids), pa.uint32())
    found, conflicts = {}, set()
    for i, row in source.records(table, (key, name), select=lambda b: pc.is_in(b[key], value_set=ids), text=(name,)):
        require_u32_keys(i, row, table, key)
        actor, value = row[key], row[name]
        previous = found.setdefault(actor, None)
        if value is not None and actor not in conflicts:
            if previous is not None and previous != value:
                conflicts.add(actor)
                found[actor] = None
            else:
                found[actor] = value
    return found, conflicts


def owner_or_group(groups):
    """Component selection including actor-level owner changes."""
    import pyarrow.compute as pc

    owners = match_labels("field_name", ("Owner",))
    selected = match_labels("group_path", groups)
    return lambda batch: pc.or_kleene(selected(batch), pc.and_kleene(owners(batch), pc.is_null(batch["object_net_guid"])))
