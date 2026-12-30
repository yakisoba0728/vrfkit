"""Single-file Arrow scans preserving physical ordinals across selections."""
from __future__ import annotations

import math
from collections import deque
from collections.abc import Callable, Collection, Iterable, Iterator, Sequence
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..core.columnar import batch_records as _projected_records
from ..core.columnar import column_values, text_predicate
from ..wire import CP_FIELDS, FIELDS, InputError, is_u32, require_u32_keys
from ._io import ManifestReader, PathArg, check_cancel, check_path, exists, require_file

Numbered = tuple[int, dict]
Selector = Callable[[Any], Any]
TEXT_FIELDS = ("field_name", "group_path", "value_str", "checkpoint_id")
FIELD_BATCH_ROWS = 65536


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
    require_text_columns(batch.schema, name)
    return text_predicate(batch[name], predicate, *args)


def match_labels(column: str, names: Iterable[str] = (), prefixes: Iterable[str] = (),
                 *, suffixes: Iterable[str] = ()) -> Selector:
    import pyarrow as pa
    import pyarrow.compute as pc

    names = set(names)
    start, end = tuple(prefixes), tuple(suffixes)
    if not names and len(start) + len(end) == 1:
        # A single prefix or suffix needs no empty lookup or union mask.
        predicate, label = (pc.starts_with, start[0]) if start else (pc.ends_with, end[0])
        return lambda batch: text_mask(batch, column, predicate, label)
    keys = pa.array(sorted(names), type=pa.string())

    def choose(values):
        mask = pc.is_in(values, value_set=keys.cast(values.type))
        for prefix in start:
            mask = pc.or_kleene(mask, pc.starts_with(values, prefix))
        for suffix in end:
            mask = pc.or_kleene(mask, pc.ends_with(values, suffix))
        return mask

    return lambda batch: text_mask(batch, column, choose)


def label_masks(column: str, *tests: Selector):
    """Evaluate independent label tests with a single dictionary gather."""
    import pyarrow as pa
    import pyarrow.compute as pc

    zero = pa.scalar(0, pa.uint8())
    bits = [pa.scalar(1 << i, pa.uint8()) for i in range(min(len(tests), 8))]

    def evaluate(batch):
        labels = batch[column]
        if not isinstance(labels, pa.DictionaryArray) or not 2 <= len(tests) <= 8:
            return tuple(test(batch) for test in tests)
        import numpy as np

        words = pa.record_batch([labels.dictionary], names=[column])
        masks = [test(words) for test in tests]
        # A null word may give a different validity bit for each test.
        # Null indices, in contrast, invalidate every bit in the gathered byte.
        if any(mask.null_count for mask in masks):
            return tuple(pc.take(mask, labels.indices) for mask in masks)
        flags = np.packbits([mask.to_numpy(zero_copy_only=False) for mask in masks],
                            axis=0, bitorder="little")[0]
        # The packed bytes have no validity bitmap. Passing their buffer
        # directly also avoids importing NumPy's masked-array machinery.
        packed = pa.Array.from_buffers(pa.uint8(), len(flags), [None, pa.py_buffer(flags)])
        gathered = pc.take(packed, labels.indices)
        return tuple(pc.not_equal(pc.bit_wise_and(gathered, bit), zero) for bit in bits)

    return evaluate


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

    if len(masks) == 1:
        return masks[0]
    return lambda batch: reduce(pc.or_kleene, (mask(batch) for mask in masks))


def _mask(batch, select: Selector):
    import pyarrow as pa

    result = select(batch)
    if not isinstance(result, (pa.Array, pa.ChunkedArray)) or result.type != pa.bool_() or len(result) != len(batch):
        raise InputError("invalid row selection")
    # A selector may combine several chunks. Arrow requires a contiguous
    # mask for replacement when a deferred selection has to be reread.
    return result.combine_chunks() if isinstance(result, pa.ChunkedArray) else result


def batch_records(batch) -> Iterator[dict]:
    """Build the common, full field projection without a Python loop per key."""
    if tuple(batch.schema.names) != FIELDS:
        yield from _projected_records(batch)
        return
    import pyarrow as pa

    # Nulls in an integer array would promote to floats via NumPy, losing
    # both their identity and precision for wide values. Keep those on Arrow.
    columns = (col.to_numpy().tolist() if not col.null_count and pa.types.is_integer(col.type)
               else column_values(col) for col in batch.columns)
    for (time, packet, channel, actor, obj, group, handle, name, checksum, width,
         raw, integer, number, flag, text) in zip(*columns, strict=True):
        yield {"time_ms": time, "packet_id": packet, "channel_index": channel,
               "actor_net_guid": actor, "object_net_guid": obj, "group_path": group,
               "handle": handle, "field_name": name, "compatible_checksum": checksum,
               "bit_count": width, "raw_bits": raw, "value_i64": integer,
               "value_f64": number, "value_bool": flag, "value_str": text}


def _numbered(base: int, indices, chosen) -> Iterator[Numbered]:
    offsets = indices.to_numpy().tolist()
    if not chosen.num_columns:
        # Arrow take on an empty projection can drop the physical row count.
        for offset in offsets:
            yield base + offset, {}
    else:
        for offset, row in zip(offsets, batch_records(chosen), strict=True):
            yield base + offset, row


def rows(path: PathArg, columns: Sequence[str] | None = None, *, required: Sequence[str] | None = None,
         select: Selector | None = None, text: Sequence[str] = (), batch_size: int = 16384,
         window: tuple[str, int | None, int | None] | None = None) -> Iterator[Numbered]:
    """Project flat columns in the requested order, without partition discovery.

    Missing optional names stay absent in the result. The source always closes
    on iterator exhaustion or cancellation, including a failed mask.
    """
    return _rows(path, columns, required=required, select=select, text=text, batch_size=batch_size, window=window)


def _rows(path, columns, *, required, select, text, batch_size, window=None, result_columns=None):
    """Apply the selector to the full input projection before narrowing returned rows."""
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
            size = len(batch)
            indices = None
            if window:
                key, low, high = window
                values = plain(batch[key])
                keep = pc.is_valid(values)
                if low is not None:
                    keep = pc.and_kleene(keep, pc.greater_equal(values, low))
                if high is not None:
                    keep = pc.and_kleene(keep, pc.less(values, high))
                if select is not None:
                    keep = pc.and_kleene(keep, _mask(batch, select))
                indices = pc.indices_nonzero(keep)
            elif select is not None:
                indices = pc.indices_nonzero(_mask(batch, select))
            if indices is None:
                yield from enumerate(batch_records(batch), start=base)
            elif len(indices):
                if result_columns is not None:
                    batch = batch.select(result_columns)
                # Release the full batch before Python rows and the next
                # Parquet batch can overlap it.
                batch = batch.take(indices)
                yield from _numbered(base, indices, batch)
            base += size
            del batch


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


def _field_mask(names, prefixes, groups, mask):
    probes = []
    if names or prefixes:
        probes.append(match_labels("field_name", names, prefixes))
    if groups:
        probes.append(match_labels("group_path", groups))
    if mask is not None:
        probes.append(mask)
    return union(*probes) if probes else None


@dataclass(slots=True, frozen=True)
class Export:
    root: Path
    info: dict

    @classmethod
    def open(cls, root: PathArg, *, optional: bool = False) -> Export:
        base = check_path(Path(root))
        return cls(base, ManifestReader().read(base, optional=optional))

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
        if columns is None:
            columns = CP_FIELDS if checkpoint else FIELDS
        return self.records("checkpoint_fields" if checkpoint else "fields", columns,
                            required=required, select=_field_mask(names, prefixes, groups, mask),
                            text=TEXT_FIELDS, batch_size=FIELD_BATCH_ROWS)

    def events(self, groups: Collection[str] = (), columns=None, *, required=None) -> Iterator[Numbered]:
        return self.records("events", columns, required=required, text=("group", "payload_name"),
                            select=match_labels("group", groups) if groups else None)

    def registry(self, *, checkpoint: bool = False) -> dict:
        from .registry import guid_batches

        result = {}
        for scopes, ids, values in guid_batches(self, checkpoint=checkpoint):
            keys = zip(scopes, ids, strict=True) if checkpoint else ids
            expected = len(result) + len(ids)
            result.update(zip(keys, values, strict=True))
            if len(result) != expected:
                raise InputError("duplicate NetGUID")
        return result

    def names(self, *, actors=False, predicate: Callable[[str], bool] | None = None,
              optional=False, select: Selector | None = None) -> tuple[dict[int, str], set[int]]:
        table, key, name = (("actors", "actor_net_guid", "class_path") if actors
                            else ("net_guids", "net_guid", "path"))
        if optional and not self.has(table):
            return {}, set()

        def pairs(source):
            for batch in source.iter_batches(columns=[key, name], use_threads=False):
                check_cancel()
                if select is not None:
                    batch = batch.filter(_mask(batch, select))
                    if not len(batch):
                        continue
                for guid, label in zip(column_values(batch[key]), column_values(batch[name]), strict=True):
                    if label and (predicate is None or predicate(label)):
                        yield guid, label

        with projected_file(self.table(table), (key, name), text_columns=(name,)) as source:
            return unique_names(pairs(source))


def _compact(batch):
    """Detach sparse matches from the complete row group's string dictionaries."""
    import pyarrow as pa

    columns = batch.columns
    for i, column in enumerate(columns):
        if isinstance(column, pa.DictionaryArray):
            active = column.indices.dictionary_encode()
            words = column.dictionary.take(active.dictionary)
            columns[i] = pa.DictionaryArray.from_arrays(active.indices, words)
    return pa.record_batch(columns, names=batch.schema.names)


def _over_budget(batch, indices, remaining):
    """Reject a projection that cannot fit before copying any large payloads."""
    import pyarrow as pa
    import pyarrow.compute as pc

    if batch.get_total_buffer_size() <= remaining:
        return False
    # Count only guaranteed data bytes. The compacted result is charged
    # separately, including offsets, validity buffers and local dictionaries.
    for column in batch.columns:
        kind = column.type
        if pa.types.is_integer(kind) or pa.types.is_floating(kind):
            remaining -= len(indices) * (kind.bit_width // 8)
        elif kind in (pa.binary(), pa.large_binary(), pa.string(), pa.large_string()):
            lengths = pc.binary_length(column).take(indices)
            remaining -= pc.sum(lengths).as_py() or 0
        if remaining < 0:
            return True
    return False


class _DeferredFields:
    """A single-use projection whose final predicate can depend on earlier rows."""

    def __init__(self, scan, select, columns):
        self.scan, self.select, self.columns = scan, select, columns
        self.buffered = deque()
        self.remaining = scan.BUFFER_BYTES
        self.consumed = False

    def capture(self, base, batch):
        import pyarrow.compute as pc

        if self.remaining < 0:
            return
        indices = pc.indices_nonzero(_mask(batch, self.select))
        if not len(indices):
            return
        self.remaining -= indices.nbytes
        if self.remaining < 0:
            self.buffered.clear()
            return
        if self.columns is not None:
            batch = batch.select(self.columns)
        if _over_budget(batch, indices, self.remaining):
            self.remaining = -1
            self.buffered.clear()
            return
        hits = _compact(batch.take(indices))
        self.remaining -= hits.get_total_buffer_size()
        if self.remaining < 0:
            self.buffered.clear()
        else:
            self.buffered.append((base, indices, hits))

    def __iter__(self):
        return self.where()

    def where(self, refine=None) -> Iterator[Numbered]:
        import pyarrow.compute as pc

        if not self.scan._complete or self.consumed:
            raise InputError("incomplete or consumed field scan")
        self.consumed = True
        if self.remaining < 0:
            yield from self._reread(refine)
            return
        try:
            while self.buffered:
                check_cancel()
                base, indices, hits = self.buffered.popleft()
                if refine is not None:
                    keep = pc.indices_nonzero(_mask(hits, refine))
                    if not len(keep):
                        continue
                    indices, hits = indices.take(keep), hits.take(keep)
                yield from _numbered(base, indices, hits)
        finally:
            self.buffered.clear()

    def _reread(self, refine):
        import pyarrow.compute as pc

        def both(batch):
            selected = _mask(batch, self.select)
            if refine is None:
                return selected
            # Refine only candidates, with exactly the columns seen in memory.
            if self.columns is not None:
                batch = batch.select(self.columns)
            hits = batch.filter(selected)
            if not len(hits):
                return selected
            return pc.replace_with_mask(selected, selected, _mask(hits, refine))

        return _rows(self.scan.source.table("fields"), FIELDS, required=None, select=both,
                     text=TEXT_FIELDS, batch_size=FIELD_BATCH_ROWS, result_columns=self.columns)


class FieldScan:
    """Read main fields once for dependent joins with independent selectors.

    The primary stream is consumed immediately. Later projections keep only
    matching Arrow rows, with original ordinals. A dense projection exceeding
    its budget is read separately instead of buffering an unbounded export.
    """

    BUFFER_BYTES = 16 << 20

    def __init__(self, source: Export):
        self.source = source
        self._pending = []
        self._started = self._complete = False

    def defer(self, names=(), *, prefixes=(), groups=(), mask=None, columns=None) -> _DeferredFields:
        select = _field_mask(names, prefixes, groups, mask)
        if self._started or select is None:
            raise InputError("expected a field selection before the scan")
        if columns is not None:
            columns = tuple(columns)
            if not columns or len(set(columns)) != len(columns) or not set(columns) <= set(FIELDS):
                raise InputError("invalid deferred projection")
        selected = _DeferredFields(self, select, columns)
        self._pending.append(selected)
        return selected

    def fields(self, names=(), *, prefixes=(), groups=(), mask=None) -> Iterator[Numbered]:
        if self._started:
            raise InputError("field scan already started")
        self._started = True
        base = 0

        def choose(batch):
            nonlocal base
            selected = select(batch)
            for projection in self._pending:
                projection.capture(base, batch)
            base += len(batch)
            return selected

        try:
            select = _field_mask(names, prefixes, groups, mask)
            if select is None:
                raise InputError("missing primary field selection")
            yield from self.source.fields(mask=choose)
            self._complete = True
        finally:
            if not self._complete:
                for projection in self._pending:
                    projection.buffered.clear()
            self._pending.clear()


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
