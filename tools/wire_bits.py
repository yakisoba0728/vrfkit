"""Bit and Parquet row readers shared by the research extractors."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

MAX_ELEMENTS = 4096
MAX_FIELDS = 128


def read_parquet(path, **options):
    """Materialize one Parquet file and close its input before returning.

    Reads on the calling thread unless `use_threads` says otherwise: the
    default pool decodes row groups in parallel, and holding several at once
    was 255-635 MB over a serial read on a 61 MB replay's export."""
    options.setdefault("use_threads", False)
    with pa.OSFile(str(path), "rb") as source:
        return pq.read_table(source, pre_buffer=False, **options)


class InputError(ValueError):
    pass


class WireError(InputError):
    """A window that cannot be decoded exactly; the message is the reason."""


class Bits:
    """LSB-first reader over a window, bounded to [pos, end). The class
    attributes are the rejection reasons a tool records; subclasses rename them."""

    __slots__ = ("raw", "pos", "end")
    TRUNCATED = "truncated"
    OVERRUN = "payload_overrun"
    PACKED_OVERFLOW = "packed_overflow"
    PACKED_UNTERMINATED = "packed_unterminated"

    def __init__(self, raw: bytes, bit_count: int):
        if (not isinstance(raw, bytes) or type(bit_count) is not int or bit_count < 0
                or len(raw) != (bit_count + 7) // 8):
            raise WireError("invalid_window")
        self.raw, self.pos, self.end = raw, 0, bit_count

    def remaining(self) -> int:
        return self.end - self.pos

    def _next(self, width: int) -> int:
        start, shift = divmod(self.pos, 8)
        value = int.from_bytes(self.raw[start:(self.pos + width + 7) // 8], "little")
        self.pos += width
        return (value >> shift) & ((1 << width) - 1)

    def read(self, width: int) -> int:
        if width < 0 or width > 64 or width > self.remaining():
            raise WireError(self.TRUNCATED)
        return self._next(width)

    def take(self, width: int) -> "Bits":
        """A reader over exactly the next `width` bits, which this one skips."""
        if width < 0 or width > self.remaining():
            raise WireError(self.OVERRUN)
        sub = object.__new__(type(self))
        sub.raw, sub.pos, sub.end = self.raw, self.pos, self.pos + width
        self.pos += width
        return sub

    def take_bytes(self, width: int) -> bytes:
        """The next `width` bits as bytes, LSB first from bit 0."""
        if width < 0 or width > self.remaining():
            raise WireError(self.OVERRUN)
        return self._next(width).to_bytes((width + 7) // 8, "little")

    def take_int(self, width: int) -> int:
        """The next `width` bits as an unsigned integer, LSB first."""
        if width < 0 or width > self.remaining():
            raise WireError(self.OVERRUN)
        return self._next(width)

    def i32(self) -> int:
        value = self.read(32)
        return value - (1 << 32) if value >= 1 << 31 else value

    def packed(self) -> int:
        """Unreal SerializeIntPacked: 7 value bits and a continue bit per byte."""
        value = 0
        for index in range(5):
            byte = self.read(8)
            if index == 4 and byte >> 1 > 15:
                raise WireError(self.PACKED_OVERFLOW)
            value |= (byte >> 1) << (7 * index)
            if not byte & 1:
                return value
        raise WireError(self.PACKED_UNTERMINATED)

    def serialize_int(self, value_max: int) -> int:
        """Unreal FBitReader::SerializeInt: bits LSB first while
        value + mask < value_max, so the width depends on the bits read."""
        if value_max < 2:
            raise WireError("serialize_int_max")
        value, mask = 0, 1
        while value + mask < value_max:
            if self.read(1):
                value |= mask
            mask <<= 1
        return value


class ArrayBits(Bits):
    """The reasons the replicated-array readers report."""

    TRUNCATED = "truncated IntPacked"
    OVERRUN = "invalid leaf width"
    PACKED_OVERFLOW = "IntPacked exceeds u32"
    PACKED_UNTERMINATED = "unterminated IntPacked"


def fastarray_header(bits: Bits):
    """(array key, base key, deleted item IDs, changed item count) after the
    FastArray support bit; the rest of `bits` holds the changed items."""
    if bits.read(1) != 1:
        raise WireError("unsupported_support_bit")
    array_key, base_key, deletes, changed = [bits.i32() for _ in range(4)]
    if min(deletes, changed) < 0:
        raise WireError("negative_count")
    # A deleted ID is 32 bits; a changed item at least 32 + 8.
    if deletes * 32 + changed * 40 > bits.remaining():
        raise WireError("count_bounds")
    return array_key, base_key, [bits.i32() for _ in range(deletes)], changed


def parse_array(raw, bit_count, allowed=None):
    """A replicated array window as (capacity, elements, [(index, handle,
    width, payload)]); every bit must be consumed."""
    if raw is None or type(bit_count) is not int or bit_count <= 0 or len(raw) != (bit_count + 7) // 8:
        raise InputError("invalid raw array window")
    bits = ArrayBits(raw, bit_count)
    capacity = bits.packed()
    if capacity > MAX_ELEMENTS:
        raise InputError("array capacity exceeds limit")
    leaves, indices = [], set()
    while True:
        encoded = bits.packed()
        if encoded == 0:
            if bits.remaining():
                raise InputError("array has residual root bits")
            return capacity, len(indices), leaves
        index = encoded - 1
        if index >= capacity or len(indices) >= MAX_ELEMENTS or index in indices:
            raise InputError("array index is duplicate or exceeds bound")
        indices.add(index)
        handles = set()
        while encoded := bits.packed():
            if len(handles) >= MAX_FIELDS:
                raise InputError("array field count exceeds limit")
            handle = encoded - 1
            if handle in handles:
                raise InputError(f"duplicate array handle {handle}")
            handles.add(handle)
            if allowed is not None and handle not in allowed:
                raise InputError(f"unexpected nested handle {handle}")
            width = bits.packed()
            if width <= 0:
                raise InputError("invalid leaf width")
            leaves.append((index, handle, width, bits.take_bytes(width)))


def exact_ref(raw, width):
    """A packed ObjectNetGuid that fills its whole leaf."""
    bits = ArrayBits(raw, width)
    value = bits.packed()
    if bits.remaining():
        raise InputError("ObjectNetGuid did not consume its leaf")
    return value


def weapon_theme(raw, width):
    """An FString after one leading 1 bit: i32 length (negative for UTF-16),
    then the terminated text."""
    bits = ArrayBits(raw, width)
    if width < 33 or bits.read(1) != 1:
        raise InputError("WeaponTheme framing differs")
    length = bits.i32()
    units, unit_bits = abs(length), 16 if length < 0 else 8
    if units * (unit_bits // 8) > 64 * 1024 or 33 + units * unit_bits != width:
        raise InputError("WeaponTheme length/framing differs")
    if units == 0:
        return ""
    payload = bits.take_bytes(units * unit_bits)
    if length < 0:
        if payload[-2:] != b"\0\0":
            raise InputError("WeaponTheme lacks UTF-16 terminator")
        return payload[:-2].decode("utf-16-le")
    if payload[-1:] != b"\0":
        raise InputError("WeaponTheme lacks byte terminator")
    return payload[:-1].decode("utf-8")


def _flat_array(column):
    return column.combine_chunks() if isinstance(column, pa.ChunkedArray) else column


def dictionary_column_to_pylist(column):
    """A column as a Python list, sharing a dictionary column's string objects."""
    if not pa.types.is_dictionary(column.type):
        return column.to_pylist()
    arr = _flat_array(column)
    values = arr.dictionary.to_pylist()
    return [values[i] if i is not None else None for i in arr.indices.to_pylist()]


def string_flags(column, predicate):
    """A `pa.bool_()` mask applying `predicate(value)` to each row's string.

    A dictionary-encoded column evaluates the predicate once per dictionary
    entry and maps rows through the indices, avoiding a full string decode;
    null rows pass None to the predicate."""
    if not pa.types.is_dictionary(column.type):
        return pa.array([bool(predicate(v)) for v in column.to_pylist()],
                        type=pa.bool_())
    arr = _flat_array(column)
    values = arr.dictionary.to_pylist()
    if not values:
        return pa.array([bool(predicate(None))] * len(arr), type=pa.bool_())
    flags = pa.array([bool(predicate(v)) for v in values], type=pa.bool_())
    taken = pc.take(flags, arr.indices)
    return pc.fill_null(taken, bool(predicate(None)))


def string_codes(column, encode, code_type=pa.int32()):
    """An integer code per row: `encode(value)` on a dictionary once per entry
    and mapped through its indices; null rows use `encode(None)`."""
    null_code = encode(None)
    if not pa.types.is_dictionary(column.type):
        return pa.array([encode(v) for v in column.to_pylist()], type=code_type)
    arr = _flat_array(column)
    values = arr.dictionary.to_pylist()
    if not values:
        return pa.array([null_code] * len(arr), type=code_type)
    codes = pa.array([encode(v) for v in values], type=code_type)
    taken = pc.take(codes, arr.indices)
    return pc.fill_null(taken, null_code)


def read_net_guids(export, *columns):
    """`(net_guids, [each column's values])` of net_guids.parquet, one entry per
    physical row and nothing deduplicated: the callers differ on what a repeated
    GUID means."""
    table = read_parquet(export / "net_guids.parquet", columns=["net_guid", *columns])
    return (dictionary_column_to_pylist(table.column("net_guid")),
            [dictionary_column_to_pylist(table.column(c)) for c in columns])


def load_net_guids(export, *columns):
    """{net_guid: its `columns`' values, one value for one column} from
    net_guids.parquet. The writer emits each GUID once, so a repeat raises."""
    guids, values = read_net_guids(export, *columns)
    out = dict(zip(guids, values[0] if len(columns) == 1 else zip(*values)))
    if len(out) != len(guids):
        raise InputError("net_guids.parquet repeats a NetGUID")
    return out


def text(batch, name):
    """A batch column as strings, for Arrow-side masks."""
    return pc.cast(batch.column(name), pa.string())


def read_selected(path, columns, mask):
    """{column: values} of the rows of a Parquet file where `mask(batch)`
    holds, in physical order; the filter runs in Arrow, batch by batch, so only
    selected rows are ever Python objects."""
    out = {name: [] for name in columns}
    with pq.ParquetFile(path, pre_buffer=False) as source:
        for batch in source.iter_batches(batch_size=65536, columns=columns, use_threads=False):
            hits = batch.filter(pc.fill_null(mask(batch), False))
            for name in columns:
                out[name] += hits.column(name).to_pylist()
    return out


def _row_group_outside(group, index, low, high):
    """True when a row group's min/max statistics prove that no value of column
    `index` lies in [low, high). No statistics never prunes."""
    stats = group.column(index).statistics
    if stats is None or not stats.has_min_max:
        return False
    return (high is not None and stats.min >= high) or (low is not None and stats.max < low)


def iter_selected(path, columns, mask, window=None, probe_columns=None):
    """(physical row ordinal, row) for each row of a Parquet file where
    `mask(batch)` holds; the filter runs in Arrow, before any row dict.

    `window=(column, low, high)` skips every row group whose statistics prove
    the column has no value in [low, high) (either bound may be None). The
    caller's `mask` must already reject rows outside the window: the skip only
    saves reading them, and ordinals still count the skipped rows.

    `probe_columns` first reads only those columns per row group and skips a
    group whose `mask` matches no row there; `mask` must only read those
    columns in that pass. It halves work for a selective predicate on a large
    table with one column dictionary."""
    ordinal = 0
    with pq.ParquetFile(path, pre_buffer=False) as source:
        if window is None and probe_columns is None:
            plan = [None]  # one stream over every row group
        else:
            index = (source.schema_arrow.names.index(window[0])
                     if window is not None else None)
            plan = range(source.num_row_groups)
        for group in plan:
            options = {}
            if group is not None:
                meta = source.metadata.row_group(group)
                if index is not None and _row_group_outside(meta, index, window[1], window[2]):
                    ordinal += meta.num_rows
                    continue
                if probe_columns is not None:
                    hit = False
                    for probe in source.iter_batches(
                            batch_size=65536, columns=probe_columns, use_threads=False,
                            row_groups=[group]):
                        if pc.any(pc.fill_null(mask(probe), False)).as_py():
                            hit = True
                            break
                    if not hit:
                        ordinal += meta.num_rows
                        continue
                options["row_groups"] = [group]
            for batch in source.iter_batches(batch_size=65536, columns=columns,
                                             use_threads=False, **options):
                positions = pc.indices_nonzero(pc.fill_null(mask(batch), False))
                if len(positions):
                    for at, row in zip(positions.to_pylist(), batch.take(positions).to_pylist()):
                        yield ordinal + at, row
                ordinal += batch.num_rows
