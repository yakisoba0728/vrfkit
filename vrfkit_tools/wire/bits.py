"""Bounded LSB-first readers for replicated values and Unreal array deltas."""
from __future__ import annotations

from collections.abc import Collection, Iterator
from typing import NamedTuple, Self

MAX_ELEMENTS = 4096
MAX_FIELDS = 128


class InputError(ValueError):
    """Evidence cannot be interpreted unambiguously."""


class WireError(InputError):
    """A field failed to satisfy its declared wire layout."""


def is_u32(value: object) -> bool:
    return type(value) is int and 0 <= value < 2**32


def is_i64(value: object) -> bool:
    return type(value) is int and -(2**63) <= value < 2**63


def valid_window(raw: object, bit_count: object, width: int | None = None) -> bool:
    return (type(bit_count) is int and bit_count >= 0 and isinstance(raw, bytes)
            and len(raw) == (bit_count + 7) // 8 and (width is None or type(width) is int and width == bit_count))


def packed_guid(value: int) -> bytes:
    if not is_u32(value):
        raise WireError("invalid_guid")
    result = bytearray()
    while True:
        value, low = divmod(value, 128)
        result.append((low << 1) | bool(value))
        if value == 0:
            return bytes(result)


class Bits:
    """The cursor and exclusive upper bound are in bits of the original field."""

    __slots__ = ("raw", "pos", "end")
    TRUNCATED = "truncated"
    OVERRUN = "payload_overrun"
    PACKED_OVERFLOW = "packed_overflow"
    PACKED_UNTERMINATED = "packed_unterminated"
    REQUIRE_MINIMAL = False

    def __init__(self, raw: bytes, bit_count: int):
        if not valid_window(raw, bit_count):
            raise WireError("invalid_window")
        self.raw = raw
        self.pos = 0
        self.end = bit_count

    def remaining(self) -> int:
        return self.end - self.pos

    def _reserve(self, width: int, *, scalar: bool = False) -> int:
        if (type(width) is not int or width < 0 or width > self.end - self.pos
                or (scalar and width > 64)):
            raise WireError(self.TRUNCATED if scalar else self.OVERRUN)
        start = self.pos
        self.pos += width
        return start

    def _value(self, start: int, width: int) -> int:
        if not width:
            return 0
        first, skip = start >> 3, start & 7
        if skip + width <= 8:
            return (self.raw[first] >> skip) & ((1 << width) - 1)
        value = int.from_bytes(self.raw[first:(start + width + 7) >> 3], "little")
        return (value >> skip) & ((1 << width) - 1)

    def read(self, width: int) -> int:
        return self._value(self._reserve(width, scalar=True), width)

    def take(self, width: int) -> Self:
        """Isolate a subfield without copying arbitrary-length byte strings."""
        part = type(self).__new__(type(self))
        part.pos = self._reserve(width)
        part.raw = self.raw
        part.end = self.pos
        return part

    def take_bytes(self, width: int) -> bytes:
        start = self._reserve(width)
        if start % 8 == self.pos % 8 == 0:
            return self.raw[start // 8:self.pos // 8]
        if width <= 1 << 17:
            return self._value(start, width).to_bytes((width + 7) // 8, "little")
        out = bytearray()
        for offset in range(start, self.pos, 1 << 17):
            size = min(self.pos - offset, 1 << 17)
            out.extend(self._value(offset, size).to_bytes((size + 7) // 8, "little"))
        return bytes(out)

    def take_int(self, width: int) -> int:
        return self._value(self._reserve(width), width)

    def i32(self) -> int:
        value = self.read(32)
        return value - (1 << 32) if value & (1 << 31) else value

    def fstring(self, *, terminator: str = "FString lacks its terminator",
                max_bytes: int | None = None) -> str:
        if max_bytes is not None and (type(max_bytes) is not int or max_bytes < 0):
            raise WireError("invalid_string_limit")
        count = self.i32()
        if count == 0:
            return ""
        unit, encoding = (2, "utf-16-le") if count < 0 else (1, "utf-8")
        size = unit * abs(count)
        if max_bytes is not None and size > max_bytes:
            raise WireError("string_limit")
        if size * 8 > self.remaining():
            raise WireError(self.TRUNCATED)
        buf = self.take_bytes(8 * size)
        if not buf.endswith(bytes(unit)):
            raise WireError(terminator)
        return buf[:-unit].decode(encoding)

    def packed(self, *, runaway_first: bool = False) -> int:
        # Each continuation uses the same bit offset. Check the subfield bound
        # before reading a byte, even when the parent has more bytes available.
        stop = self.pos + 8
        if stop > self.end:
            raise WireError(self.TRUNCATED)
        index, skip, raw = self.pos >> 3, self.pos & 7, self.raw
        byte = raw[index]
        if skip:
            byte = (byte >> skip) | ((raw[index + 1] << (8 - skip)) & 0xff)
        self.pos = stop
        result = byte >> 1
        if not byte & 1:
            return result
        for shift in (7, 14, 21, 28):
            stop += 8
            if stop > self.end:
                raise WireError(self.TRUNCATED)
            index += 1
            byte = raw[index]
            if skip:
                byte = (byte >> skip) | ((raw[index + 1] << (8 - skip)) & 0xff)
            self.pos = stop
            if shift == 28:
                if runaway_first and byte & 1:
                    raise WireError(self.PACKED_UNTERMINATED)
                if byte >> 5:
                    raise WireError(self.PACKED_OVERFLOW)
            result |= (byte >> 1) << shift
            if not byte & 1:
                if self.REQUIRE_MINIMAL and not byte:
                    raise WireError("nonminimal_packed")
                return result
        raise WireError(self.PACKED_UNTERMINATED)

    def serialize_int(self, value_max: int) -> int:
        if type(value_max) is not int or value_max < 1:
            raise WireError("serialize_int_max")
        value, mask = 0, 1
        while value + mask < value_max:
            if self.read(1):
                value |= mask
            mask <<= 1
        return value


class ExactBits(Bits):
    __slots__ = ()
    REQUIRE_MINIMAL = True

    def finish(self) -> None:
        if self.remaining() != 0:
            raise WireError("residual_bits")

    def check_padding(self, reason: str = "padding") -> None:
        used = self.end % 8
        if used and self.raw[self.end // 8] >> used:
            raise WireError(reason)

    def member(self, handle: int, reason: str = "array_member") -> Self:
        if type(handle) is not int or not 0 <= handle < 0xffffffff:
            raise WireError(reason)
        # The low nine bits of two single-byte packed values contain the
        # complete one-based member ID and both zero continuation flags.
        if handle < 127 and self.pos + 16 <= self.end:
            header = self._value(self.pos, 16)
            if header & 0x1ff == (handle + 1) << 1:
                self.pos += 16
                return self.take(header >> 9)
        if self.packed() != handle + 1:
            raise WireError(reason)
        return self.take(self.packed())

    def array_indices(self, count: int, *, index_error: str = "array_index",
                      end_error: str = "array_terminator") -> Iterator[int]:
        if type(count) is not int or count < 0:
            raise WireError("array_count")
        for index in range(count):
            if self.packed() != index + 1:
                raise WireError(index_error)
            yield index
        if self.packed() != 0:
            raise WireError(end_error)


class ArrayBits(Bits):
    __slots__ = ()
    TRUNCATED = "truncated IntPacked"
    OVERRUN = "invalid leaf width"
    PACKED_OVERFLOW = "IntPacked exceeds u32"
    PACKED_UNTERMINATED = "unterminated IntPacked"


class Leaf(NamedTuple):
    index: int
    handle: int
    width: int
    payload: bytes


class Delta(NamedTuple):
    capacity: int
    elements: int
    leaves: list[Leaf]


def _delta(raw: bytes, size: int, allowed: Collection[int] | None, canonical: bool,
           trailer: bool) -> tuple[Delta, bool]:
    if not valid_window(raw, size) or not size:
        raise InputError("invalid raw array window")
    stream = ExactBits(raw, size) if canonical else ArrayBits(raw, size)
    if isinstance(stream, ExactBits):
        stream.check_padding("array_padding")
    capacity = stream.packed()
    if capacity > MAX_ELEMENTS:
        raise InputError("array capacity exceeds limit")
    indices: set[int] = set()
    values: list[Leaf] = []
    while token := stream.packed():
        index = token - 1
        if index >= capacity or index in indices:
            raise InputError("array index is duplicate or exceeds bound")
        indices.add(index)
        handles: set[int] = set()
        while member := stream.packed():
            if len(handles) == MAX_FIELDS:
                raise InputError("array field count exceeds limit")
            handle = member - 1
            if handle in handles:
                raise InputError(f"duplicate array handle {handle}")
            if allowed is not None and handle not in allowed:
                raise InputError(f"unexpected nested handle {handle}")
            handles.add(handle)
            width = stream.packed()
            values.append(Leaf(index, handle, width, stream.take_bytes(width)))
    spare = stream.remaining() == 8 and trailer
    if (spare and stream.read(8)) or stream.remaining():
        raise InputError("array has residual root bits")
    return Delta(capacity, len(indices), values), spare


def parse_array(raw: bytes, bit_count: int, allowed: Collection[int] | None = None,
                *, canonical: bool = False) -> Delta:
    return _delta(raw, bit_count, allowed, canonical, False)[0]


def array_window(raw: bytes, bit_count: int, allowed: Collection[int] | None = None,
                 *, canonical: bool = False) -> tuple[Delta, bool]:
    return _delta(raw, bit_count, allowed, canonical, True)


def fastarray_header(bits: Bits, *, max_items: int | None = None) -> tuple[int, int, list[int], int]:
    if bits.read(1) == 0:
        raise WireError("unsupported_support_bit")
    current, base, removed, changed = (bits.i32() for _ in range(4))
    if removed < 0 or changed < 0:
        raise WireError("negative_count")
    if max_items is not None and max(removed, changed) > max_items:
        raise WireError("item_count")
    if 32 * removed + 40 * changed > bits.remaining():
        raise WireError("count_bounds")
    return current, base, [bits.i32() for _ in range(removed)], changed


def exact_ref(raw: bytes, width: int) -> int:
    # Complete, minimally encoded short references need no cursor. Delegate
    # every malformed or longer window to the checked reader for exact errors.
    if type(raw) is bytes and type(width) is int and width == 8 * len(raw):
        if width == 8 and not raw[0] & 1:
            return raw[0] >> 1
        if width == 16 and raw[0] & 1 and raw[1] and not raw[1] & 1:
            return (raw[0] >> 1) | (raw[1] << 6)
        if width == 24 and raw[0] & raw[1] & 1 and raw[2] and not raw[2] & 1:
            return (raw[0] >> 1) | ((raw[1] >> 1) << 7) | (raw[2] << 13)
    reader = ExactBits(raw, width)
    ref = reader.packed()
    if reader.remaining():
        raise InputError("ObjectNetGuid did not consume its leaf")
    return ref


def weapon_theme(raw: bytes, width: int) -> str:
    reader = ArrayBits(raw, width)
    if width < 33 or not reader.read(1):
        raise InputError("WeaponTheme framing differs")
    try:
        result = reader.fstring(max_bytes=65536, terminator="WeaponTheme lacks terminator")
    except UnicodeDecodeError as exc:
        raise InputError("WeaponTheme encoding") from exc
    except WireError as exc:
        if "terminator" in str(exc):
            kind = "UTF-16" if raw[4] & 1 else "byte"
            raise InputError(f"WeaponTheme lacks {kind} terminator") from exc
        raise InputError("WeaponTheme length/framing differs") from exc
    if reader.remaining():
        raise InputError("WeaponTheme length/framing differs")
    return result
