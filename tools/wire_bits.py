"""Bit and Parquet row readers shared by the research extractors."""
from __future__ import annotations

from collections import deque
from dataclasses import dataclass, field
from functools import lru_cache
from io import BytesIO
from itertools import repeat
import math
import re
import struct

import numpy as np
import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

MAX_ELEMENTS = 4096
MAX_FIELDS = 128
PROPERTY_SUFFIX = re.compile(r"_\d+_[0-9A-F]{32}$")
_VALUE_TYPES = {"value_i64": int, "value_f64": float, "value_bool": bool, "value_str": str}
VALUE_COLUMNS = tuple(_VALUE_TYPES)
# Canonical field projections. Tuple readers rely on this order even when
# the Parquet columns are stored in a different order.
ACTOR_COORDINATES = ("time_ms", "packet_id", "channel_index", "actor_net_guid")
OBJECT_COORDINATES = (*ACTOR_COORDINATES, "object_net_guid")
GROUP_COORDINATES = (*OBJECT_COORDINATES, "group_path")
COORDINATE_COLUMNS = (*GROUP_COORDINATES, "handle")
FIELD_LABELS = ("group_path", "field_name")
FIELD_IDENTITY = (*GROUP_COORDINATES, "field_name", "handle", "compatible_checksum", "bit_count")
PROPERTY_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path",
                    "field_name", "bit_count", "raw_bits", *VALUE_COLUMNS]
RAW_FIELDS = [*COORDINATE_COLUMNS, "field_name", "compatible_checksum", "bit_count", "raw_bits"]
FIELDS = [*RAW_FIELDS, *VALUE_COLUMNS]
CP_FIELDS = ["checkpoint_index", "checkpoint_id", *FIELDS]
# Readers checking a value_i64 against the wire still need to detect other projections.
OTHER_TYPED = ("other_typed", VALUE_COLUMNS[1:])


def read_parquet(path, **options):
    """Materialize one Parquet file and close its input before returning.

    Reads on the calling thread unless `use_threads` says otherwise: the
    default pool decodes row groups in parallel, and holding several at once
    was 255-635 MB over a serial read on a 61 MB replay's export."""
    options.setdefault("use_threads", False)
    # A single flat projection needs neither dataset discovery nor the
    # dataset scanner's read-ahead. Unlike read_table, ParquetFile silently
    # drops unknown names, so defer nontrivial projections to read_table.
    columns = options.get("columns")
    if options.keys() <= {"columns", "use_threads"} and (
            columns is None or isinstance(columns, list) and len(set(columns)) == len(columns)):
        with pq.ParquetFile(path, pre_buffer=False) as source:
            names = source.schema_arrow.names
            if columns is None or set(columns).issubset(names):
                # ParquetFile returns every column with a matching name.
                if len(set(names)) != len(names):
                    require_projection(source, names if columns is None else columns)
                return source.read(**options)
    with pa.OSFile(str(path), "rb") as source:
        return pq.read_table(source, pre_buffer=False, **options)


class InputError(ValueError):
    pass


class WireError(InputError):
    """A window that cannot be decoded exactly; the message is the reason."""


def declaration_index(members, duplicate, *, missing=None, unique=()):
    """Index a scope by handle, retaining legacy omissions where permitted.

    Flattened RPC parameters have only the function's handle. A name and
    checksum used to select such a parameter must identify a single slot.
    Other identities, including nested array members, may legitimately recur.
    """
    fields = {}
    for handle, name, crc in members:
        if handle is None and missing:
            raise InputError(missing)
        if handle in fields:
            raise InputError(duplicate)
        identity = name, crc
        if identity in unique and identity in fields.values():
            raise InputError("duplicate top-level parameter declaration")
        fields[handle] = identity
    return fields


def has_other_typed(row):
    """A non-integer projection, as individual values or the OTHER_TYPED scan flag."""
    return (row.get("other_typed", False) is not False or row.get("value_f64") is not None
            or row.get("value_bool") is not None or row.get("value_str") is not None)


def check_typed_column(row, column, reason, *, expected=None):
    """Allow only the named optional projection, with its exact exported type.

    Pass column=None for a raw-only field. Structured or floating-point
    decoders can omit expected and apply their own comparison rules.
    """
    for name, kind in _VALUE_TYPES.items():
        value = row[name]
        if value is not None and (name != column or type(value) is not kind
                                  or expected is not None and value != expected):
            raise WireError(reason)


def require_u32_keys(ordinal, row, source, *keys):
    """Validate join keys on a selected row, after any sparse probe."""
    for key in keys:
        value = row[key]
        if type(value) is not int or not 0 <= value <= 0xFFFFFFFF:
            raise InputError(f"{source} row {ordinal} has invalid {key}")


_FIELD_KEYS = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid")
_CHANNEL_KEYS = (*_FIELD_KEYS, "channel_index")


def _invalid_field_key(row, first, keys, optional_clocks=False):
    for key in keys:
        value = row[key]
        if value != first[key]:
            return key
        if value is None and (key == "object_net_guid" or optional_clocks and key in ("time_ms", "packet_id")):
            continue
        if type(value) is not int or not 0 <= value <= 0xFFFFFFFF:
            return key
    # Actor writes have no subobject. GUID zero records an unresolved reference.
    if row["object_net_guid"] and row["object_net_guid"] == row["actor_net_guid"]:
        return "object_net_guid"
    return None


def same_coordinates(row, first, *, same_handle=True):
    """Check each RPC or array member, including its head, before joining.

    An RPC shares one handle throughout. Array leaves have their own.

    Checksums belong to individual parameters. They may be absent, but
    Python's equality between bool, float and int is never wire evidence.
    """
    if _invalid_field_key(row, first, _CHANNEL_KEYS):
        return False
    handle, checksum = row["handle"], row["compatible_checksum"]
    return (type(handle) is int and 0 <= handle <= 0xFFFFFFFF and (not same_handle or handle == first["handle"])
            and isinstance(row["group_path"], str) and row["group_path"] == first["group_path"]
            and (checksum is None or type(checksum) is int and 0 <= checksum <= 0xFFFFFFFF))


def field_scope(row, scope):
    """Main fields have neither checkpoint key. Snapshot IDs may repeat across indices."""
    index, label = row.get("checkpoint_index"), row.get("checkpoint_id")
    if scope is None:
        return index is None and label is None
    return (type(index) is int and 0 <= index <= 0xFFFFFFFF and index == scope
            and isinstance(label, str) and bool(label))


def remember_checkpoint(labels, row):
    """Validate and remember the one text ID belonging to this checkpoint index."""
    index, label = row.get("checkpoint_index"), row.get("checkpoint_id")
    return (index is not None and field_scope(row, index)
            and labels.setdefault(index, label) == label)


def same_array_source(row, parent):
    """Match physical fields within a single array or registration."""
    return (same_coordinates(row, parent, same_handle=False)
            and field_scope(row, parent.get("checkpoint_index"))
            and row.get("checkpoint_id") == parent.get("checkpoint_id"))


def valid_array_index(index):
    """Match a canonical child ordinal that can fit in a wire array."""
    return (len(index) <= len(str(MAX_ELEMENTS)) and index.isascii() and index.isdecimal()
            and (len(index) == 1 or index[0] != "0") and int(index) < MAX_ELEMENTS)


def indexed_member(name, root):
    """Split a replicated array leaf. The wire index is canonical ASCII decimal."""
    index, _, member = name[len(root) + 1:].partition("].")
    if not member or not valid_array_index(index):
        raise InputError(f"invalid {root} index or member")
    return int(index), member


def require_field_clock(ordinal, row):
    """A selected field must have both clocks before entering a history."""
    require_u32_keys(ordinal, row, "fields", "time_ms", "packet_id")


def require_field_keys(ordinal, row, *, optional_clocks=False):
    """Check coordinates used to group property writes and RPC parameters."""
    if key := _invalid_field_key(row, row, _FIELD_KEYS, optional_clocks):
        raise InputError(f"fields row {ordinal} has invalid {key}")


def packed_guid(value: int) -> bytes:
    """Match a NetGUID in raw RPC columns even if the typed overlay disagrees."""
    if type(value) is not int or not 0 <= value <= 0xFFFFFFFF:
        raise WireError("invalid_guid")
    data = bytearray()
    while value >= 128:
        data.append((value & 127) * 2 + 1)
        value >>= 7
    data.append(value * 2)
    return bytes(data)


def raw_hex(raw):
    """Keep absent bytes distinct from an empty buffer in JSON evidence."""
    if raw is None:
        return None
    if not isinstance(raw, (bytes, bytearray, memoryview)):
        # Floats also have a hex() method, but it describes a numeric value.
        raise InputError("expected a binary payload")
    return raw.hex()


def empty_payload(row):
    """An empty command carries a zero bit count and no raw buffer."""
    return type(row["bit_count"]) is int and row["bit_count"] == 0 and row["raw_bits"] is None


def valid_window(raw, bit_count, width=None):
    """An exact byte buffer for the declared bit count and optional fixed width."""
    return (isinstance(raw, bytes) and type(bit_count) is int and bit_count >= 0
            and (width is None or bit_count == width)
            and len(raw) == (bit_count + 7) // 8)


def vector_text(text):
    """Parse the exporter's (x,y,z) representation, including nonfinite values."""
    if not isinstance(text, str) or not text.startswith("(") or not text.endswith(")"):
        return None
    try:
        x, y, z = map(float, text[1:-1].split(","))
    except ValueError:
        return None
    return x, y, z


def finite_vector_text(text):
    """Return an exported vector only if all three coordinates are finite."""
    point = vector_text(text)
    return point if point is not None and all(map(math.isfinite, point)) else None


def finite_measurements(values, *, size=None):
    """Accept finite Arrow numbers only. Booleans and formatted numerals are not coordinates."""
    if size is not None and (not isinstance(values, (tuple, list)) or len(values) != size):
        return False
    return all(type(value) in (int, float) and math.isfinite(value) for value in values)


def finite_vectors(*vectors):
    """Require three finite numeric coordinates in every position, angle or velocity."""
    return all(finite_measurements(vector, size=3) for vector in vectors)


def same_number(left, right):
    """Compare decoded numbers exactly, including the sign of zero."""
    return left == right and (left != 0 or math.copysign(1., left) == math.copysign(1., right))


def vector_text_matches(text, xyz):
    shown = vector_text(text)
    return shown is not None and struct.pack("<3d", *shown) == struct.pack("<3d", *xyz)


def check_effect_pairs(typed, pairs):
    """Check ordered JSON effect tags and their GUID, float32 or VectorDouble values."""
    if not isinstance(typed, list) or len(typed) != len(pairs):
        raise ValueError("effect array length")
    for item, (tag, value) in zip(typed, pairs):
        if (not isinstance(item, dict) or item.keys() != {"tag", "value"}
                or type(item["tag"]) is not int or item["tag"] != tag):
            raise ValueError("effect tag")
        shown = item["value"]
        if isinstance(value, tuple):
            matches = (isinstance(shown, dict) and shown.keys() == {"x", "y", "z"}
                       and all(type(shown[k]) in (float, int) and same_number(shown[k], v)
                               for k, v in zip("xyz", value)))
        elif isinstance(value, float):
            matches = (type(shown) in (float, int)
                       and struct.pack("<f", shown) == struct.pack("<f", value))
        else:
            matches = type(shown) is int and shown == value
        if not matches:
            raise ValueError("effect value")


def vector_double(text, raw, bit_count):
    """Return a finite VectorDouble and its source, or a rejection reason.

    The exporter prints round-trippable doubles. Compare the bytes so opposite
    signs of zero cannot pass as identical. A missing source can be omitted,
    but conflicting evidence cannot establish a coordinate.
    """
    typed = vector_text(text) if text is not None else None
    decoded = struct.unpack("<3d", raw) if valid_window(raw, bit_count, 192) else None
    if ((typed and not all(map(math.isfinite, typed)))
            or (decoded and not all(map(math.isfinite, decoded)))):
        return None, "nonfinite"
    if text is not None and raw is not None:
        if typed is None or decoded is None or struct.pack("<3d", *typed) != raw:
            return None, "disagree"
    if typed is not None:
        return typed, "typed"
    if decoded is not None:
        return decoded, "raw"
    return None, "missing"


def counted_vector(text, raw, bit_count, counts, nonfinite):
    """Decode one VectorDouble and account for an alternate source or disagreement."""
    point, status = vector_double(text, raw, bit_count)
    if status == "nonfinite":
        counts[nonfinite] += 1
    elif status == "disagree":
        counts["vector rows where typed and raw disagree"] += 1
    elif status == "raw":
        counts["vector rows read from raw bits"] += 1
    return point


def require_vector_double(raw, bit_count, width_error, value_error):
    """Require three finite doubles from a complete window, preserving the caller's reasons."""
    point, source = vector_double(None, raw, bit_count)
    if point is None:
        raise WireError(value_error if source == "nonfinite" else width_error)
    return point


class Bits:
    """LSB-first reader over a window, bounded to [pos, end). The class
    attributes are the rejection reasons a tool records; subclasses rename them."""

    __slots__ = ("raw", "pos", "end")
    TRUNCATED = "truncated"
    OVERRUN = "payload_overrun"
    PACKED_OVERFLOW = "packed_overflow"
    PACKED_UNTERMINATED = "packed_unterminated"
    REQUIRE_MINIMAL = False

    def __init__(self, raw: bytes, bit_count: int):
        if not valid_window(raw, bit_count):
            raise WireError("invalid_window")
        self.raw, self.pos, self.end = raw, 0, bit_count

    def remaining(self) -> int:
        return self.end - self.pos

    def _next(self, width: int) -> int:
        if not width:
            return 0
        pos = self.pos
        start, shift = pos >> 3, pos & 7
        self.pos = pos + width
        if width + shift <= 8:
            value = self.raw[start]
        else:
            value = int.from_bytes(self.raw[start:(self.pos + 7) >> 3], "little")
        return (value >> shift) & ((1 << width) - 1)

    def read(self, width: int) -> int:
        if type(width) is not int or not 0 <= width <= 64 or self.pos + width > self.end:
            raise WireError(self.TRUNCATED)
        return self._next(width)

    def _require_width(self, width):
        if type(width) is not int or not 0 <= width <= self.remaining():
            raise WireError(self.OVERRUN)

    def take(self, width: int) -> "Bits":
        """A reader over exactly the next `width` bits, which this one skips."""
        self._require_width(width)
        sub = object.__new__(type(self))
        sub.raw, sub.pos, sub.end = self.raw, self.pos, self.pos + width
        self.pos += width
        return sub

    def take_bytes(self, width: int) -> bytes:
        """The next `width` bits as bytes, LSB first from bit 0."""
        self._require_width(width)
        start = self.pos
        if (start | width) & 7 == 0:
            self.pos += width
            return self.raw[start >> 3:self.pos >> 3]
        # Whole-payload integers, shifted copies and masks can each be
        # as large as the wire field. Keep them local to one 32 KiB chunk.
        chunk = 32 * 1024
        if width <= chunk * 8:
            return self._next(width).to_bytes((width + 7) // 8, "little")
        out = BytesIO()
        while width:
            part = min(width, chunk * 8)
            out.write(self._next(part).to_bytes((part + 7) // 8, "little"))
            width -= part
        return out.getvalue()

    def take_int(self, width: int) -> int:
        """The next `width` bits as an unsigned integer, LSB first."""
        self._require_width(width)
        return self._next(width)

    def i32(self) -> int:
        value = self.read(32)
        return value - (1 << 32) if value >= 1 << 31 else value

    def fstring(self, *, terminator="FString lacks its terminator"):
        """Read one null-terminated archive string, including unaligned fields."""
        length = self.i32()
        if not length:
            return ""
        unit = 1 if length > 0 else 2
        width = abs(length) * unit * 8
        if width > self.remaining():
            raise WireError(self.TRUNCATED)
        data = self.take_bytes(width)
        if data[-unit:] != b"\0" * unit:
            raise WireError(terminator)
        return data[:-unit].decode("utf-8" if unit == 1 else "utf-16-le")

    def packed(self, *, runaway_first=False) -> int:
        """Unreal SerializeIntPacked, seven value bits and one continue bit.

        Evidence validation calls a fifth continuing byte a runaway even
        when its payload also overflows. Other readers report overflow first.
        """
        # Most handles and widths occupy a single byte. Any continuation
        # starts at the same bit offset in the next byte.
        raw, pos, end = self.raw, self.pos, self.end
        if pos + 8 > end:
            raise WireError(self.TRUNCATED)
        index, shift = pos >> 3, pos & 7
        byte = raw[index]
        if shift:
            byte = ((byte | raw[index + 1] << 8) >> shift) & 0xff
        pos += 8
        self.pos = pos
        value = byte >> 1
        if not byte & 1:
            return value
        for offset in (7, 14, 21, 28):
            if pos + 8 > end:
                raise WireError(self.TRUNCATED)
            index += 1
            byte = raw[index]
            if shift:
                byte = ((byte | raw[index + 1] << 8) >> shift) & 0xff
            pos += 8
            self.pos = pos
            if offset == 28:
                if runaway_first and byte & 1:
                    raise WireError(self.PACKED_UNTERMINATED)
                if byte > 31:
                    raise WireError(self.PACKED_OVERFLOW)
            value |= (byte >> 1) << offset
            if not byte & 1:
                if not byte and self.REQUIRE_MINIMAL:
                    raise WireError("nonminimal_packed")
                return value
        raise WireError(self.PACKED_UNTERMINATED)

    def serialize_int(self, value_max: int) -> int:
        """Unreal FBitReader::SerializeInt: bits LSB first while
        value + mask < value_max, so the width depends on the bits read."""
        if type(value_max) is not int or value_max < 1:
            raise WireError("serialize_int_max")
        # Before the highest set bit of value_max, even an all-ones
        # prefix plus the next mask is strictly below value_max.
        width = value_max.bit_length() - 1
        if self.pos + width > self.end:
            self.pos = self.end  # preserve the bitwise reader's short-read position
            raise WireError(self.TRUNCATED)
        value = self._next(width)
        mask = 1 << width
        if value + mask < value_max and self.read(1):
            value |= mask
        return value


class ExactBits(Bits):
    """Require minimal IntPacked widths and let callers assert full consumption."""

    REQUIRE_MINIMAL = True

    def check_padding(self, reason):
        """For a complete raw field, check unused high bits without advancing."""
        if self.end % 8 and self.raw[-1] >> (self.end % 8):
            raise WireError(reason)

    def array_indices(self, count, *, index_error="array_index", end_error="array_terminator"):
        """Read a dense array's one-based indices, then its final zero on exhaustion.

        The route checks the count and consumes one complete element per iteration.
        Sparse updates use parse_array instead.
        """
        if type(count) is not int or count < 0:
            raise WireError("array_count")
        for i in range(count):
            if self.packed() != i + 1:
                raise WireError(index_error)
            yield i
        if self.packed():
            raise WireError(end_error)

    def member(self, handle, reason="array_member"):
        """Read an expected one-based member header and isolate its bounded payload."""
        if type(handle) is not int or not 0 <= handle < 0xFFFFFFFF or self.packed() != handle + 1:
            raise WireError(reason)
        return self.take(self.packed())

    def finish(self):
        if self.remaining():
            raise WireError("residual_bits")


_SCALAR_COLUMN = {"float": "value_f64", "bool": "value_bool", "int": "value_i64",
                  "ref": "value_i64", "enum": "value_i64", "i64": "value_i64"}
_SCALAR_BOUNDS = {"ref": (0, 1 << 32), "int": (-(1 << 31), 1 << 31), "enum": (0, 256),
                  "i64": (-(1 << 63), 1 << 63)}
_SCALAR_PROJECTIONS = {kind: (column, _VALUE_TYPES[column], *(k for k in VALUE_COLUMNS if k != column))
                       for kind, column in _SCALAR_COLUMN.items()}
_packed_reference = lru_cache(maxsize=4096)(packed_guid)


def optional_scalar(row, kind, *, allow_double=False):
    """A typed value or an exact raw fallback for the gunfight and spike views.

    Invalid projections are input errors. A missing or unreadable raw
    fallback returns None. Callers account for non-finite values separately.
    """
    column, expected, a, b, c = _SCALAR_PROJECTIONS[kind]
    typed = row[column]
    if (typed is not None and type(typed) is not expected
            or row[a] is not None or row[b] is not None or row[c] is not None):
        raise WireError(f"invalid projection for {column}")
    if typed is not None and kind in _SCALAR_BOUNDS:
        low, high = _SCALAR_BOUNDS[kind]
        if not low <= typed < high:
            raise InputError(f"{column} outside the {kind} range")
    raw, width = row["raw_bits"], row["bit_count"]
    if raw is None:
        return typed, False
    value = None
    if valid_window(raw, width):
        if kind == "ref":
            if typed is not None:
                if width == len(raw) * 8 and raw == _packed_reference(typed):
                    return typed, False
            else:
                try:
                    bits = ExactBits(raw, width)
                    value = bits.packed()
                    bits.finish()
                except WireError:
                    return None, False
        elif kind == "int" and width == 32:
            value, = struct.unpack("<i", raw)
        elif kind == "i64" and width == 64:
            value, = struct.unpack("<q", raw)
        elif kind == "enum" and 0 < width <= 8:
            value = raw[0] & ((1 << width) - 1)
        elif kind == "bool" and width == 1:
            value = bool(raw[0] & 1)
        elif kind == "float" and (width == 32 or allow_double and width == 64):
            value, = struct.unpack("<f" if width == 32 else "<d", raw)
    if typed is not None:
        if (value is None or not same_number(typed, value)
                and not (kind == "float" and math.isnan(typed) and math.isnan(value))):
            raise InputError(f"{column} disagrees with the raw {kind} window")
        return typed, False
    return value, value is not None


def owner_reference(row):
    """Check the Owner property, keeping an absent typed owner unknown."""
    value, _ = optional_scalar(row, "ref")
    if value and value == row["actor_net_guid"]:
        raise InputError("Owner cannot be the actor itself")
    return row["value_i64"]


def remember_component(owners, row):
    """A nonzero component GUID belongs to just one actor within the stream."""
    obj, actor = row["object_net_guid"], row["actor_net_guid"]
    if obj and owners.setdefault(obj, actor) != actor:
        raise InputError(f"conflicting actor for component {obj}")


class ArrayBits(Bits):
    """The reasons the replicated-array readers report."""

    TRUNCATED = "truncated IntPacked"
    OVERRUN = "invalid leaf width"
    PACKED_OVERFLOW = "IntPacked exceeds u32"
    PACKED_UNTERMINATED = "unterminated IntPacked"


def fastarray_header(bits: Bits, *, max_items: int | None = None):
    """(array key, base key, deleted item IDs, changed item count) after the
    FastArray support bit; the rest of `bits` holds the changed items."""
    if bits.read(1) != 1:
        raise WireError("unsupported_support_bit")
    array_key, base_key, deletes, changed = [bits.i32() for _ in range(4)]
    if min(deletes, changed) < 0:
        raise WireError("negative_count")
    if max_items is not None and max(deletes, changed) > max_items:
        raise WireError("item_count")
    # A deleted ID is 32 bits; a changed item at least 32 + 8.
    if deletes * 32 + changed * 40 > bits.remaining():
        raise WireError("count_bounds")
    return array_key, base_key, [bits.i32() for _ in range(deletes)], changed


def parse_array(raw, bit_count, allowed=None, *, canonical=False):
    """A replicated array window as (capacity, elements, [(index, handle,
    width, payload)]). A zero-width field still records presence as b"".
    Member readers decide whether that width is meaningful. Require both
    terminators and full consumption, even when the Rust diagnostic walker
    can salvage an unterminated prefix. Canonical mode also requires
    minimal packed integers and zero high padding bits."""
    return _array_window(raw, bit_count, allowed, canonical, False)[0]


def array_window(raw, bit_count, allowed=None, *, canonical=False):
    """Return (parsed array, had_trailer) for routes permitting a spare zero byte."""
    return _array_window(raw, bit_count, allowed, canonical, True)


def _array_window(raw, bit_count, allowed, canonical, allow_trailer):
    try:
        bits = ExactBits(raw, bit_count) if canonical else ArrayBits(raw, bit_count)
    except WireError as exc:
        raise InputError("invalid raw array window") from exc
    if not bit_count:
        raise InputError("invalid raw array window")
    if canonical:
        bits.check_padding("array_padding")
    capacity = bits.packed()
    if capacity > MAX_ELEMENTS:
        raise InputError("array capacity exceeds limit")
    leaves, indices = [], set()
    while True:
        encoded = bits.packed()
        if encoded == 0:
            trailer = allow_trailer and bits.remaining() == 8
            if (trailer and bits.read(8)) or bits.remaining():
                raise InputError("array has residual root bits")
            return (capacity, len(indices), leaves), trailer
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
            leaves.append((index, handle, width, bits.take_bytes(width)))


def exact_ref(raw, width):
    """A minimally packed ObjectNetGuid that fills its whole leaf."""
    bits = ExactBits(raw, width)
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
        encoding, payload = "utf-16-le", payload[:-2]
    else:
        if payload[-1:] != b"\0":
            raise InputError("WeaponTheme lacks byte terminator")
        encoding, payload = "utf-8", payload[:-1]
    try:
        return payload.decode(encoding)
    except UnicodeDecodeError as exc:
        raise InputError("WeaponTheme encoding") from exc


def dictionary_column_to_pylist(column):
    """A column as a Python list, sharing a dictionary column's string objects."""
    return column_values(column, intern={})


def string_flags(column, predicate):
    """A `pa.bool_()` mask applying `predicate(value)` to each row's string.

    A dictionary-encoded column evaluates the predicate once per dictionary
    entry and maps rows through the indices, avoiding a full string decode;
    null rows pass None to the predicate."""
    return string_codes(column, lambda value: bool(predicate(value)), pa.bool_())


def string_codes(column, encode, code_type=pa.int32()):
    """An integer code per row: `encode(value)` on a dictionary once per entry
    and mapped through its indices; null rows use `encode(None)`."""
    if not pa.types.is_dictionary(column.type):
        return pa.array([encode(v) for v in column.to_pylist()], type=code_type)
    if isinstance(column, pa.ChunkedArray):
        # Local dictionaries may contain nulls or have more distinct values
        # between them than fit the index type. Combine only the mapped codes.
        chunks = [string_codes(chunk, encode, code_type) for chunk in column.chunks]
        return pa.concat_arrays(chunks) if chunks else pa.array([], type=code_type)
    codes = pa.array([encode(v) for v in column.dictionary.to_pylist()], type=code_type)
    mapped = codes.take(column.indices)
    return pc.fill_null(mapped, encode(None)) if column.indices.null_count else mapped


def read_net_guids(export, *columns):
    """`(net_guids, [each column's values])` of net_guids.parquet, one entry per
    physical row and nothing deduplicated: the callers differ on what a repeated
    GUID means."""
    table = read_parquet(export / "net_guids.parquet", columns=["net_guid", *columns])
    keys = uint32_column(table.column("net_guid"), "net_guid", "net_guids")
    if keys.null_count:
        raise InputError("net_guids.parquet has a null net_guid")
    values = []
    for name in columns:
        column = table.column(name)
        if name == "outer_net_guid":
            column = uint32_column(column, name, "net_guids")
        elif name == "path":
            require_text_columns(table.schema, name)
        values.append(column_values(column))
    return column_values(keys), values


def load_net_guids(export, *columns):
    """{net_guid: its `columns`' values, one value for one column} from
    net_guids.parquet. The writer emits each GUID once, so a repeat raises."""
    guids, values = read_net_guids(export, *columns)
    out = dict(zip(guids, values[0] if len(columns) == 1 else zip(*values)))
    if len(out) != len(guids):
        raise InputError("net_guids.parquet repeats a NetGUID")
    return out


def event_table(path, columns=("group", "time1"), *, optional=(), all_columns=False):
    """Read projected event evidence in physical order, even for an empty export."""
    with pq.ParquetFile(path, pre_buffer=False) as source:
        names = source.schema_arrow.names
        selected = names if all_columns else [*columns, *(key for key in optional if key in names)]
        require_projection(source, [*columns, *selected])
        require_text_columns(source.schema_arrow, "group")
        return source.read(columns=selected, use_threads=False).select(selected)


def event_rows(export, *, all_columns=False):
    """Full payload evidence for group validation in physical event order."""
    columns = ["group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
               "payload_seconds", "raw_payload"]
    table = event_table(export / "events.parquet", columns, optional=("time2",), all_columns=all_columns)
    require_text_columns(table.schema, "payload_name")
    return column_records(table)


def character_deaths(export):
    """Yield physical ordinal, clock and victim for each characterDeath event.

    Callers account for missing evidence separately. A populated key must
    have the exported integer type and range before any match or subtraction.
    """
    table = event_table(export / "events.parquet", ["group", "time1", "word1"])
    for ordinal, row in enumerate(column_records(table)):
        if row["group"] == "characterDeath":
            for key in ("time1", "word1"):
                if row[key] is not None:
                    require_u32_keys(ordinal, row, "events", key)
            yield ordinal, row["time1"], row["word1"]


def present(column):
    """Validity of a batch column, including nulls in dictionary values."""
    if pa.types.is_dictionary(column.type):
        if isinstance(column, pa.ChunkedArray):
            return pa.chunked_array([present(c) for c in column.chunks], type=pa.bool_())
        if column.dictionary.null_count:
            return pc.fill_null(pc.is_valid(column.dictionary).take(column.indices), False)
    return pc.is_valid(column)


def value_masks(batch, *, with_overlap=False):
    """Rows with any populated typed value and, optionally, more than one.

    Accumulate Boolean bitmaps so no integer count array is needed per row.
    A typed false, zero or empty string is evidence just like any other value.
    """
    populated = present(batch.column(VALUE_COLUMNS[0]))
    overlap = None
    for name in VALUE_COLUMNS[1:]:
        valid = present(batch.column(name))
        if with_overlap:
            both = pc.and_(populated, valid)
            overlap = both if overlap is None else pc.or_(overlap, both)
        populated = pc.or_(populated, valid)
    return populated, overlap


def _require_text(kind, name):
    if pa.types.is_dictionary(kind):
        kind = kind.value_type
    if not (pa.types.is_string(kind) or pa.types.is_large_string(kind) or pa.types.is_null(kind)):
        raise InputError(f"expected a string column for {name}")


def require_text_columns(schema, *names):
    """Reject non-text labels before casting them to strings for a mask or join."""
    for name in names:
        _require_text(schema.field(name).type, name)


def text(batch, name):
    """A batch column as strings, for Arrow-side masks."""
    column = batch.column(name)
    _require_text(column.type, name)
    return pc.cast(column, pa.string())


def _string_dictionary(column):
    return (pa.types.is_dictionary(column.type)
            and (pa.types.is_string(column.type.value_type)
                 or pa.types.is_large_string(column.type.value_type)))


def text_mask(batch, name, predicate, *args):
    """Evaluate predicate(strings, *args) once per dictionary entry, then gather.

    A null index never visits the dictionary. Apply the same predicate to
    null explicitly, since equality, membership and Kleene combinations can
    give different answers there.
    """
    column = batch.column(name)
    if not _string_dictionary(column):
        return predicate(text(batch, name), *args)
    if isinstance(column, pa.ChunkedArray):
        return pa.chunked_array([_dictionary_mask(chunk, predicate, args) for chunk in column.chunks],
                                type=pa.bool_())
    return _dictionary_mask(column, predicate, args)


def field_pairs(pairs):
    """Match exact non-null (group_path, field_name) pairs.

    Give each group a bit. A name can be valid in several groups.
    Evaluate both on the local dictionary, preserving each row's alignment.
    """
    groups, names = {}, {}
    for group, name in pairs:
        flag = groups.setdefault(group, 1 << len(groups))
        names[name] = names.get(name, 0) | flag
    if len(groups) > 64:
        raise ValueError("field_pairs supports at most 64 distinct groups")
    dtype = pa.uint8() if len(groups) <= 8 else pa.uint64()

    def flags(batch, name, lookup):
        column = batch.column(name)
        if _string_dictionary(column):
            return string_codes(column, lambda word: lookup.get(word, 0), dtype)
        keys = pa.array(list(lookup), pa.string())
        indices = pc.index_in(text(batch, name), keys)
        return pa.array(list(lookup.values()), dtype).take(indices)

    def mask(batch):
        left = flags(batch, "group_path", groups)
        right = flags(batch, "field_name", names)
        return pc.fill_null(pc.not_equal(pc.bit_wise_and(left, right), pa.scalar(0, dtype)), False)

    return mask


def owner_or_group(batch, groups):
    """Actor-level Owner writes plus the requested component groups, even unnamed fields."""
    owners = text_mask(batch, "field_name", pc.equal, "Owner")
    owner = pc.and_(pc.fill_null(owners, False), pc.is_null(batch.column("object_net_guid")))
    return pc.or_(owner, text_mask(batch, "group_path", pc.is_in, groups))


def _dictionary_mask(column, predicate, args):
    matches = predicate(pc.cast(column.dictionary, pa.string()), *args)
    mask = matches.take(column.indices)
    if column.indices.null_count:
        missing = predicate(pa.nulls(1, type=pa.string()), *args)[0]
        if missing.is_valid:
            mask = pc.if_else(column.indices.is_null(), missing, mask)
    return mask


def _selected_dictionary(column):
    """Limit sparse selections to the dictionary entries they reference."""
    used = column.indices.dictionary_encode()
    return used.indices, column.dictionary.take(used.dictionary)


def column_values(column, intern=None):
    """As Arrow's to_pylist, sharing dictionary strings without a scalar per row.

    An optional dict shares strings across separate calls, e.g. the batches
    of a packet window. Process chunks separately as their dictionaries can
    assign different indices to the same text.
    """
    if not len(column):
        return []
    if isinstance(column, pa.ChunkedArray):
        if column.num_chunks == 1:
            return column_values(column.chunk(0), intern)
        result = []
        for chunk in column.chunks:
            result.extend(column_values(chunk, intern))
        return result
    if _string_dictionary(column):
        indices, values = column.indices, column.dictionary
        if len(indices) < len(values):
            indices, values = _selected_dictionary(column)
        try:
            words = values.to_pylist()
        except UnicodeDecodeError:
            # An unused word can be invalid even when every row decodes.
            indices, values = _selected_dictionary(column)
            words = values.to_pylist()
        if intern is not None:
            words = [intern.setdefault(word, word) for word in words]
        # Keep dictionary decoding and interning even if no index is valid.
        if indices.null_count == len(indices):
            return [None] * len(indices)
        # The signed index leaves -1 free even for a full int8 dictionary.
        lookup = np.asarray(words + [None], dtype=object)
        if indices.null_count:
            indices = pc.fill_null(pc.cast(indices, pa.int64()), -1)
        return lookup[indices.to_numpy()].tolist()
    if column.null_count == len(column):
        return [None] * len(column)
    if (pa.types.is_integer(column.type) or pa.types.is_boolean(column.type)
            or column.type in (pa.float32(), pa.float64())):
        if not column.null_count:
            return column.to_numpy(zero_copy_only=False).tolist()
        # Fill before conversion to preserve 64-bit integers exactly, then
        # restore the validity mask in the Python object array.
        fill = False if pa.types.is_boolean(column.type) else 0
        dense = pc.fill_null(column, fill).to_numpy(zero_copy_only=False)
        # Like to_pylist, widen a signaling float32 NaN to a Python NaN.
        # Some NumPy versions signal invalid during this object conversion.
        with np.errstate(invalid="ignore"):
            values = dense.astype(object)
        values[column.is_null().to_numpy(zero_copy_only=False)] = None
        return values.tolist()
    return column.to_pylist()


def column_rows(table):
    """Tuples in projection order, sharing repeated dictionary strings."""
    if not table.num_columns:
        return repeat((), table.num_rows)
    return zip(*(column_values(column) for column in table.columns), strict=True)


def column_records(table, names=None):
    """Like table.to_pylist(), yielding one record at a time after projection."""
    names = table.column_names if names is None else tuple(names)
    if len(names) != table.num_columns:
        raise ValueError("record labels must match the projection width")
    if len(set(names)) != len(names):
        raise KeyError("ambiguous record labels")
    for row in column_rows(table):
        yield dict(zip(names, row, strict=True))


def uint32_column(column, name, source):
    """Accept alternate integer widths only when every value fits the export type."""
    if column.type == pa.uint32():
        return column
    if pa.types.is_dictionary(column.type):
        column = pc.dictionary_decode(column)
    if pa.types.is_integer(column.type) or pa.types.is_null(column.type):
        try:
            return pc.cast(column, pa.uint32())
        except pa.ArrowInvalid:
            pass
    raise ValueError(f"{source}.parquet column {name!r} must contain uint32 values")


def require_selected_keys(batch, selected, required, nullable=()):
    """Validate field coordinates without checking unrelated rows.

    Native uint32 columns already establish the range. For older exports,
    select before casting so even a negative foreign value is irrelevant.
    """
    keys = (*required, *nullable)
    pair = "actor_net_guid" in keys and "object_net_guid" in keys
    guids = {}
    for key in keys:
        values = batch.column(key)
        identity = pair and key in ("actor_net_guid", "object_net_guid")
        if not identity and values.type == pa.uint32() and (not values.null_count or key in nullable):
            continue
        hits = values.filter(selected)
        if pa.types.is_dictionary(hits.type):
            hits = pc.dictionary_decode(hits)
        if key in required and hits.null_count:
            raise InputError(f"fields.parquet has a null {key}")
        if len(hits) > hits.null_count:
            checked = uint32_column(hits, key, "fields")
            if identity:
                guids[key] = checked
    if len(guids) == 2:
        actor, obj = guids["actor_net_guid"], guids["object_net_guid"]
        if pc.any(pc.and_(pc.not_equal(obj, 0), pc.equal(actor, obj))).as_py():
            raise InputError("fields.parquet has a self-referential object_net_guid")


def movement_key(batch, name):
    """Check a movement coordinate before arithmetic or key comparisons."""
    column = uint32_column(batch[name], name, "movement")
    if column.null_count:
        raise InputError(f"missing movement coordinates in {name!r}")
    return column


def require_checkpoint_keys(table, *columns):
    for column in columns:
        if table[column].null_count:
            raise InputError(f"null {column} in a checkpoint table")


def checkpoint_coordinate(table, name):
    """A checkpoint join coordinate is a u32 even in a wider Parquet column."""
    values = table[name]
    if values.type == pa.uint32():
        return values
    if len(values) and not pa.types.is_integer(values.type):
        raise InputError(f"expected integer {name} in a checkpoint table")
    try:
        return pc.cast(values, pa.uint32())
    except pa.ArrowInvalid as exc:
        raise InputError(f"out of range {name} in a checkpoint table") from exc


@dataclass
class CheckpointGroup:
    scope: int
    path: str
    path_index: int | None
    slots: int | None
    fields: list = field(default_factory=list)


def pack_u32_keys(scope, ordinal):
    """Pair two u32 Arrow columns in one u64 key. A null part gives a null key."""
    return pc.add(pc.multiply(scope, pa.scalar(1 << 32, pa.uint64())), ordinal)


def _checkpoint_join_keys(table, keys):
    """Pack the two checked u32s, keeping the path index as an independent witness."""
    scope = checkpoint_coordinate(table, keys[0])
    ordinal = checkpoint_coordinate(table, keys[1])
    if len(keys) == 3:
        checkpoint_coordinate(table, keys[2])
    return pack_u32_keys(scope, ordinal)


def _selected_checkpoint_groups(groups, keys, select, slots):
    require_checkpoint_keys(groups, *keys, "group_path")
    require_text_columns(groups.schema, "group_path")
    if slots:
        checkpoint_coordinate(groups, "declared_slots")
    packed = _checkpoint_join_keys(groups, keys)
    # A duplicate in another path can still invalidate a selected group.
    counts = pc.value_counts(packed)
    repeated = counts.field("values").filter(pc.greater(counts.field("counts"), 1))
    conflicts = {value >> 32 for value in repeated.to_pylist()}
    mask = string_codes(groups["group_path"], select, pa.bool_())
    selected = {}
    for key, row in zip(column_values(packed.filter(mask)), column_rows(groups.filter(mask)), strict=True):
        selected[key] = CheckpointGroup(row[0], row[len(keys)], row[2] if len(keys) == 3 else None,
                                        row[-1] if slots else None)
    return selected, conflicts


def checkpoint_labels(table, labels, selected=None):
    """A single label per index. Legacy tables can omit the label entirely."""
    indices = checkpoint_coordinate(table, "checkpoint_index")
    if indices.null_count:
        raise InputError("null checkpoint_index")
    if "checkpoint_id" not in table.schema.names:
        return
    require_text_columns(table.schema, "checkpoint_id")
    identities = pa.table({"index": indices, "label": pc.cast(table["checkpoint_id"], pa.string())})
    if selected is not None:
        identities = identities.filter(selected)
    for index, label in column_rows(identities.group_by(["index", "label"], use_threads=False).aggregate([])):
        if not label or labels.setdefault(index, label) != label:
            raise InputError("invalid or conflicting checkpoint_id")


def checkpoint_groups(export, select, *, slots=False, checksum=True, optional_key=None, labels=None):
    """Return selected groups and the checkpoint indices with conflicting joins.

    Match by ordinal, cross-checking the path index. Some readers accept a
    reduced pair of tables with one coordinate omitted on *both* sides. A
    one-sided omission or a null key can never establish a declaration.
    Each reader decides how to handle conflicting scopes and repeated handles.
    checksum=None also reads available checksums in older, name-only projections.
    """
    with (pq.ParquetFile(export / "checkpoint_export_groups.parquet", pre_buffer=False) as g,
          pq.ParquetFile(export / "checkpoint_export_fields.parquet", pre_buffer=False) as f):
        group_keys, field_keys = ["checkpoint_index"], ["checkpoint_index"]
        for left, right in (("ordinal", "group_ordinal"), ("path_name_index", "path_name_index")):
            if left in g.schema_arrow.names and right in f.schema_arrow.names:
                group_keys.append(left)
                field_keys.append(right)
            elif left != optional_key or left in g.schema_arrow.names or right in f.schema_arrow.names:
                raise InputError(f"missing checkpoint declaration key {left} or {right}")
        group_columns = [*group_keys, "group_path"]
        field_columns = [*field_keys, "handle", "rendered_name"]
        if checksum or (checksum is None and "compatible_checksum" in f.schema_arrow.names):
            field_columns.append("compatible_checksum")
        slots = slots or "declared_slots" in g.schema_arrow.names
        if slots:
            group_columns.append("declared_slots")
        check_slot = "slot" in f.schema_arrow.names
        if check_slot:
            field_columns.append("slot")
        for source, names in ((g, group_columns), (f, field_columns)):
            if missing := set(names).difference(source.schema_arrow.names):
                raise InputError(f"missing checkpoint declaration columns: {sorted(missing)}")
        require_text_columns(f.schema_arrow, "rendered_name")
        labels = {} if labels is None else labels
        groups = g.read(columns=[*group_columns, "checkpoint_id"], use_threads=False)
        checkpoint_labels(groups, labels)
        selected, conflicts = _selected_checkpoint_groups(groups.select(group_columns), group_keys, select, slots)
        wanted = pa.array(list(selected), pa.uint64())
        by_index = list(selected.values())
        for batch in f.iter_batches(columns=[*field_columns, "checkpoint_id"], use_threads=False):
            checkpoint_labels(batch, labels)
            require_checkpoint_keys(batch, *(name for name in field_columns
                                             if checksum is not None or name != "compatible_checksum"))
            for name in ("handle", "compatible_checksum", "slot"):
                if name in field_columns:
                    checkpoint_coordinate(batch, name)
            keys = _checkpoint_join_keys(batch, field_keys)
            if not selected:
                continue
            indices = pc.index_in(keys, value_set=wanted)
            if indices.null_count == len(indices):
                continue
            mask = indices.is_valid()
            members = batch.select(field_columns[2:]).filter(mask)
            for index, row in zip(column_values(indices.filter(mask)), column_rows(members), strict=True):
                group = by_index[index]
                if len(field_keys) == 3:
                    if group.path_index != row[0]:
                        conflicts.add(group.scope)
                        continue
                    row = row[1:]
                # Full checkpoint declarations carry both a slot and its
                # handle. Even a familiar name on a different slot is invalid.
                if ((check_slot and row[-1] != row[0])
                        or group.slots is not None and row[0] >= group.slots):
                    conflicts.add(group.scope)
                    continue
                group.fields.append(row[:-1] if check_slot else row)
    return selected.values(), conflicts


def read_selected(path, columns, mask, *, u32_keys=(), nullable_u32=(), text_columns=()):
    """{column: values} of the rows of a Parquet file where `mask(batch)`
    holds, in physical order; the filter runs in Arrow, batch by batch, so only
    selected rows are ever Python objects. Check label types before filtering
    and integer keys on selected rows. Only nullable_u32 allows a missing key."""
    out = {name: [] for name in columns}
    columns = list(out)  # A repeated projection still has one list per name.
    with pq.ParquetFile(path, pre_buffer=False) as source:
        require_projection(source, columns)
        if text_columns:
            require_text_columns(source.schema_arrow, *text_columns)
        for _, batch, selected in selected_batches(source, columns, mask):
            hits = batch.filter(selected)
            if not hits.num_rows:
                continue
            for name in columns:
                column = hits.column(name)
                if name in u32_keys or name in nullable_u32:
                    column = uint32_column(column, name, path.stem)
                    if name in u32_keys and column.null_count:
                        raise InputError(f"{path.name} has a null {name}")
                out[name].extend(column_values(column))
    return out


def unique_names(pairs):
    """Keep the sole non-null label per GUID and report every conflict once."""
    names, conflicts = {}, set()
    for guid, name in pairs:
        if name is None:
            names.setdefault(guid, None)
        elif not isinstance(name, str):
            raise InputError("invalid actor or registry path")
        elif guid not in conflicts:
            old = names.get(guid)
            if old is not None and old != name:
                conflicts.add(guid)
                names[guid] = None
            else:
                names[guid] = name
    return names, conflicts


def actor_class_names(export):
    """Per-GUID actor classes and conflicts, ignoring null closing paths."""
    table = read_parquet(export / "actors.parquet", columns=["actor_net_guid", "class_path"])
    guids = uint32_column(table["actor_net_guid"], "actor_net_guid", "actors")
    if guids.null_count:
        raise InputError("actors.parquet has a null actor_net_guid")
    return unique_names(zip(column_values(guids), column_values(table["class_path"]), strict=True))


def selected_guid_names(export, guids, *, actors=False):
    """Selected registry paths or actor classes, preserving repeats and null names."""
    if actors:
        path, key, name = export / "actors.parquet", "actor_net_guid", "class_path"
    else:
        path, key, name = export / "net_guids.parquet", "net_guid", "path"
    wanted = pa.array(sorted(guids), pa.uint32())
    table = read_selected(path, [key, name], lambda b: pc.is_in(b[key], value_set=wanted),
                          u32_keys=(key,))
    return zip(table[key], table[name], strict=True)


def _statistic_index(source, name):
    """Row group metadata indexes Parquet leaves, not top-level Arrow fields."""
    require_projection(source, (name,))
    schema = source.schema
    matches = [i for i, leaf in enumerate(schema.names) if leaf == name and schema.column(i).path == name]
    return matches[0] if len(matches) == 1 else None


def _row_group_outside(group, index, low, high):
    """True when a row group's min/max statistics prove that no value of column
    `index` lies in [low, high). No statistics never prunes."""
    stats = group.column(index).statistics
    if stats is None or not stats.has_min_max:
        return False
    return (high is not None and stats.min >= high) or (low is not None and stats.max < low)


def rows_at(batch, positions, ordinal, *, tuple_columns=None):
    """Materialize only selected rows, numbered relative to the file start.

    `positions` are indices in this batch. `ordinal` counts all preceding
    physical rows, including batches and row groups that did not match.
    Supply `tuple_columns` to return tuples in that order instead of dicts.
    """
    if not len(positions):
        return
    if batch.num_columns:
        hits = batch.take(positions)
    else:
        # With no columns, take skips bounds checks and Table loses the
        # result length. A null array costs no value or validity buffer.
        checked = pa.nulls(batch.num_rows).take(positions)
        hits = pa.record_batch([checked], names=["_"]).select([])
    names = hits.schema.names
    if tuple_columns is not None and names != tuple_columns:
        hits = hits.select(tuple_columns)
    yield from _numbered_rows(hits, positions, ordinal, names if tuple_columns is None else None)


def _numbered_rows(hits, positions, ordinal, names=None):
    rows = column_rows(hits) if names is None else column_records(hits, names)
    for at, row in zip(positions.to_numpy().tolist(), rows, strict=True):
        yield ordinal + at, row


class _PendingSelection:
    """Defer errors in columns used only by a later filter until that stream is read."""
    def __init__(self, mask):
        self._mask = mask
        self._error = None
        self._rows = deque()

    def _select(self, batch):
        if self._error is None:
            try:
                return _checked_mask(batch, self._mask(batch))
            except (KeyError, pa.ArrowException) as exc:
                self._error = exc.with_traceback(None)
        return pa.repeat(False, batch.num_rows)


class PendingRows(_PendingSelection):
    """A sparse filter to collect during a wider scan, then drain once.

    A missing mask selects no rows. Rows matching multiple filters share
    a dict and must be treated as read-only.
    """
    def __iter__(self):
        while self._rows:
            yield self._rows.popleft()
        if self._error is not None:
            raise self._error


def _compact_batch(batch):
    """Avoid retaining whole row-group dictionaries for a handful of hits."""
    columns = batch.columns
    changed = False
    for i, column in enumerate(columns):
        if _string_dictionary(column) and len(column) < len(column.dictionary):
            indices, values = _selected_dictionary(column)
            columns[i] = pa.DictionaryArray.from_arrays(indices, values, ordered=column.type.ordered)
            changed = True
    return pa.RecordBatch.from_arrays(columns, names=batch.schema.names) if changed else batch


def _presence_columns(columns, presence):
    if presence is None:
        return columns
    if columns is None or presence[0] in columns:
        raise ValueError("presence requires explicit columns and a distinct label")
    return [*columns, *presence[1]]


def _with_presence(batch, columns, presence, *, allow_missing=False):
    """Project selected columns plus a bit for any populated optional input."""
    label, optional = presence
    flags = None
    names = batch.schema.names
    for name in optional:
        if name in names:
            valid = present(batch.column(name))
            flags = valid if flags is None else pc.or_(flags, valid)
    if flags is None:
        flags = pa.repeat(False, batch.num_rows)
    if allow_missing:
        columns = [name for name in columns if name in names]
    return pa.RecordBatch.from_arrays(
        [*batch.select(columns).columns, flags], names=[*columns, label])


class PendingTuples(_PendingSelection):
    """Retain a dense secondary selection in Arrow until the primary scan ends.

    The reader adds these columns to its projection. If the projected buffers
    exceed the budget, discard them and let the caller repeat the scan.
    """
    def __init__(self, mask, columns, *, limit_bytes, presence=None):
        super().__init__(mask)
        self.columns = tuple(columns)
        self.presence = presence
        self.read_columns = tuple(_presence_columns(self.columns, presence))
        if not self.columns:
            raise ValueError("columns required")
        self._remaining = limit_bytes
        self.overflow = False

    def _append(self, batch, ordinal, mask):
        positions = pc.indices_nonzero(mask)
        if not len(positions):
            return
        try:
            # Select before take so unrelated values never enter the buffer.
            positions = pc.cast(positions, pa.uint32())
            selected = (batch.select(self.columns) if self.presence is None else
                        _with_presence(batch, self.columns, self.presence))
            hits = _compact_batch(selected.take(positions))
        except (KeyError, pa.ArrowException) as exc:
            self._error = exc.with_traceback(None)
            return
        self._remaining -= hits.get_total_buffer_size() + positions.nbytes
        if self._remaining < 0:
            self._rows.clear()
            self.overflow = True
        else:
            self._rows.append(_numbered_rows(hits, positions, ordinal))

    def dict_rows(self, path):
        """Drain the selected columns as dicts, with a fresh scan as fallback.

        A secondary projection can fail on an optional column. Repeating
        the original scan lets its consumer decide which keys are required.
        """
        if self.overflow or self._error is not None:
            self._rows.clear()
            yield from iter_selected(path, list(self.columns), self._mask, presence=self.presence)
        else:
            names = self.columns if self.presence is None else (*self.columns, self.presence[0])
            for ordinal, values in self:
                yield ordinal, dict(zip(names, values, strict=True))

    def __iter__(self):
        if self.overflow:
            raise RuntimeError("pending tuples exceeded the buffer limit, repeat the scan")
        while self._rows:
            # A consumer may stop and resume partway through a batch.
            row = next(self._rows[0], None)
            if row is None:
                self._rows.popleft()
            else:
                yield row
        if self._error is not None:
            raise self._error


def _checked_mask(batch, mask):
    if (not isinstance(mask, (pa.Array, pa.ChunkedArray)) or mask.type != pa.bool_()
            or len(mask) != batch.num_rows):
        raise ValueError("expected one boolean per input row")
    return mask


def _collect_rows(batch, ordinal, primary, collect, primary_columns, order, presence):
    masks, sparse = [primary], []
    for pending in collect:
        if isinstance(pending, PendingTuples):
            if not pending.overflow:
                pending._append(batch, ordinal, pending._select(batch))
        else:
            sparse.append(pending)
            masks.append(pending._select(batch))
    if not sparse:
        positions = pc.indices_nonzero(primary)
        if presence is not None and len(positions):
            batch = _with_presence(batch, primary_columns, presence, allow_missing=order is None)
    if presence is None and primary_columns is not None:
        # A legacy export may omit optional columns from either projection.
        batch = batch.select([i for i, name in enumerate(batch.schema.names) if name in primary_columns])
    if not sparse:
        yield from rows_at(batch, positions, ordinal, tuple_columns=order)
        return
    union = primary
    for mask in masks[1:]:
        union = pc.or_kleene(union, mask)
    positions = pc.indices_nonzero(union)
    if not len(positions):
        return
    # Null misses just this filter, even when another filter selects the row.
    hits = (pc.take(m, positions) for m in masks)
    flags = [column_values(pc.fill_null(m, False) if m.null_count else m) for m in hits]
    for item, selected in zip(rows_at(batch, positions, ordinal), zip(*flags, strict=True), strict=True):
        for n, pending in enumerate(sparse, 1):
            if selected[n]:
                pending._rows.append(item)
        if selected[0]:
            yield item


def iter_text_matches(path, columns, /, *, optional=(), **labels):
    """Probe sparse row groups by label before reading the payload columns.

    Each label is one string or an iterable of accepted strings. The file
    path is positional so the registry's path column can also be a filter.
    Yield the physical ordinal and both payload and label columns.
    Require every named label and payload column even on empty inputs.
    Return additional optional columns where the source carries them.
    """
    if not labels:
        raise ValueError("expected at least one text filter")
    predicates = [(name, pc.equal, value) if isinstance(value, str)
                  else (name, pc.is_in, pa.array(list(value), type=pa.string()))
                  for name, value in labels.items()]

    def selected(batch):
        matches = text_mask(batch, *predicates[0])
        for predicate in predicates[1:]:
            matches = pc.and_(matches, text_mask(batch, *predicate))
        return matches

    projection = list(dict.fromkeys([*columns, *labels]))
    return iter_selected(path, [*projection, *optional], selected, probe_columns=list(labels),
                         require_columns=projection, text_columns=tuple(labels))


def require_projection(source, columns, *, optional=False):
    """Check projected names even if the reader yields no batches. Optional names may be absent."""
    schema = source.schema_arrow
    names = schema.names
    if optional and len(set(names)) == len(names):
        return
    required = set(names if columns is None else columns)
    missing = required.difference(names)
    if missing and not optional:
        raise KeyError(f"missing Parquet columns: {', '.join(sorted(missing))}")
    ambiguous = [name for name in required - missing if schema.get_field_index(name) < 0]
    if ambiguous:
        raise KeyError(f"ambiguous Parquet columns: {', '.join(sorted(ambiguous))}")


def iter_selected(path, columns, mask, window=None, probe_columns=None, *, batch_size=65536,
                  as_tuple=False, require_columns=False, collect=(), presence=None, text_columns=(),
                  fill_missing=()):
    """(physical row ordinal, row) for each row of a Parquet file where
    `mask(batch)` holds; the filter runs in Arrow, before any row dict.

    `window=(column, low, high)` skips every row group whose statistics prove
    the column has no value in [low, high) (either bound may be None). The
    caller's `mask` must already reject rows outside the window: the skip only
    saves reading them, and ordinals still count the skipped rows.

    `probe_columns` first reads only those required columns per row group and skips a
    group whose `mask` matches no row there; `mask` must only read those
    columns in that pass. It halves work for a selective predicate on a large
    table with one column dictionary. Smaller `batch_size` limits the live
    projected columns for wide rows. `as_tuple` yields each row as a tuple in
    the requested column order. A missing column on a selected batch is an
    error in this mode because it would shift every following value.
    Set `require_columns` to True to check the projection even on an empty
    result, or pass the required subset alongside optional columns.
    `text_columns` also checks the types of specific labels before filtering.
    For old exports, `fill_missing` lists optional columns to append as
    nulls before the main mask and projection. Probes and required columns
    still need real data. By default, missing optional dict keys are omitted.

    For presence=(label, names), append one Boolean indicating whether any
    of those optional columns has a non-null value. The mask sees the input
    columns and the result retains only this flag alongside the projection.
    For a full scan, pass PendingRows or PendingTuples filters in collect.
    PendingTuples columns widen the scan without adding keys to primary
    row dicts. They can share a tuple or presence projection because their
    filters run on the original columns. Drain them after the iterator.
    """
    if collect:
        collect = tuple(pending for pending in collect if pending._mask is not None)
    read_columns = _presence_columns(columns, presence)
    if collect and (window is not None or probe_columns is not None):
        raise ValueError("collect requires a full scan")
    if (as_tuple or presence) and any(not isinstance(p, PendingTuples) for p in collect):
        raise ValueError("tuple and presence projections require PendingTuples collectors")
    with pq.ParquetFile(path, pre_buffer=False) as source:
        require_projection(source, columns, optional=require_columns is not True)
        if require_columns and require_columns is not True and columns is not None:
            require_projection(source, require_columns)
        missing = ()
        if fill_missing:
            if columns is None or not set(fill_missing) <= set(columns):
                raise ValueError("fill_missing requires projected columns")
            missing = tuple(dict.fromkeys(k for k in fill_missing if k not in source.schema_arrow.names))
            require_projection(source, set(fill_missing) - set(missing))
        if text_columns:
            require_text_columns(source.schema_arrow, *(k for k in text_columns if k not in missing))
        order = None
        if as_tuple:
            order = list(columns) if columns is not None else source.schema_arrow.names
            if presence is not None:
                order.append(presence[0])
        primary_columns = columns if presence is not None else None
        if collect and read_columns is not None:
            extra = dict.fromkeys(name for pending in collect if isinstance(pending, PendingTuples)
                                  for name in pending.read_columns if name not in read_columns)
            if extra:
                primary_columns = columns
                read_columns = [*read_columns, *extra]
        for ordinal, batch, selected in selected_batches(
                source, read_columns, mask, window, probe_columns, batch_size=batch_size, missing=missing):
            if collect:
                yield from _collect_rows(batch, ordinal, selected, collect, primary_columns, order, presence)
            else:
                # indices_nonzero ignores nulls, like filter's default drop.
                positions = pc.indices_nonzero(selected)
                if presence is not None and len(positions):
                    batch = _with_presence(batch, columns, presence, allow_missing=not as_tuple)
                yield from rows_at(batch, positions, ordinal, tuple_columns=order)
                del positions
            # Both sides of the generator must release a row group before reading the next.
            del batch, selected


def selected_batches(source, columns, mask, window=None, probe_columns=None, *, batch_size=65536, missing=()):
    """Yield physical base ordinal, projected batch and mask from an open ParquetFile.

    As in iter_selected, time windows and probes can skip whole row groups.
    The caller owns the reader and applies the final selection.
    """
    ordinal = 0
    if window is None and probe_columns is None:
        plan = [None]  # one stream over every row group
    else:
        index = _statistic_index(source, window[0]) if window is not None else None
        if probe_columns is not None:
            require_projection(source, probe_columns)
        plan = range(source.num_row_groups)
    for group in plan:
        options = {}
        if group is not None:
            meta = source.metadata.row_group(group)
            if index is not None and _row_group_outside(meta, index, window[1], window[2]):
                ordinal += meta.num_rows
                continue
            if probe_columns is not None:
                if not any(pc.any(_checked_mask(probe, mask(probe))).as_py() for probe in source.iter_batches(
                        batch_size=65536, columns=probe_columns, use_threads=False,
                        row_groups=[group])):
                    ordinal += meta.num_rows
                    continue
            options["row_groups"] = [group]
        for batch in source.iter_batches(batch_size=batch_size, columns=columns,
                                         use_threads=False, **options):
            if missing:
                nulls = pa.nulls(batch.num_rows)
                batch = pa.RecordBatch.from_arrays([*batch.columns, *([nulls] * len(missing))],
                                                   names=[*batch.schema.names, *missing])
            yield ordinal, batch, _checked_mask(batch, mask(batch))
            ordinal += batch.num_rows
            del batch
