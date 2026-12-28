"""Exact scalar and sparse delta readers shared by the reflection queries.

The caller verifies the live declarations. A resolver receives the immediate
parent Field and an absolute zero-based child handle. It returns the verified
checksum and layout, or None for an unknown declaration. Offsets are relative
to the beginning of the supplied array, including for nested members.
"""
from __future__ import annotations

import math
import re
import struct
from typing import NamedTuple

from wire_bits import ExactBits, MAX_ELEMENTS, MAX_FIELDS, WireError

_NUMBERS = {"i32": "<i", "u32": "<I", "i64": "<q", "u64": "<Q", "f32": "<f", "f64": "<d"}
_CODES = {f"code{i}": i for i in range(1, 9)}
_QUANTIZED = {f"quant{i}": i for i in (1, 10, 100)}
KINDS = frozenset((*_NUMBERS, *_CODES, "flag", "ref", "packed", "word", "name", "string", "text",
                   "tagged", "subject", "unique_subject", "attribute_path", *_QUANTIZED,
                   "vector", "triple", "rotation", "normal"))


class Name(NamedTuple):
    index: int | None
    text: str | None
    number: int | None


class AttributePath(NamedTuple):
    name: str
    owner_net_guid: int


class Field(NamedTuple):
    handle: int
    checksum: int


class Member(NamedTuple):
    field: Field
    bit_offset: int
    bit_count: int
    kind: str
    value: object


class Edit(NamedTuple):
    index: int
    members: tuple[Member, ...]


class Delta(NamedTuple):
    capacity: int
    edits: tuple[Edit, ...]

    def resize_only(self):
        return bool(self.capacity and not self.edits)

    def leaf_counts(self):
        """Return typed and opaque leaf counts, including explicit empty writes."""
        typed = opaque = 0
        for edit in self.edits:
            for member in edit.members:
                if isinstance(member.value, Delta):
                    a, b = member.value.leaf_counts()
                    typed += a
                    opaque += b
                elif member.kind == "opaque":
                    opaque += 1
                else:
                    typed += 1
        return typed, opaque


def window(raw, bit_count):
    bits = ExactBits(raw, bit_count)
    if bit_count >= 2**32:
        raise WireError("field_length")
    bits.check_padding("field_padding")
    return bits


def _string(bits, *, text=False):
    try:
        s = bits.fstring(max_bytes=65536)
    except UnicodeError as exc:
        raise WireError("string_encoding") from exc
    if not text and "\0" in s:
        raise WireError("string_nul")
    return s


def _inline(bits, *, text=False):
    s, n = _string(bits, text=text), bits.i32()
    if n < 0:
        raise WireError("negative_name_number")
    return Name(None, s, n)


def _finite(v):
    if not math.isfinite(v):
        raise WireError("nonfinite")
    return v


def _quantized(bits, scale):
    width, scaled = bits.read(6), bits.read(1)
    if not width:
        fmt = "<ddd" if scaled else "<fff"
        return tuple(map(_finite, struct.unpack(fmt, bits.take_bytes(8 * struct.calcsize(fmt)))))
    sign = 1 << (width - 1)
    divisor = scale if scaled else 1
    return tuple(((bits.read(width) ^ sign) - sign) / divisor for _ in range(3))


def _archive_bool(bits):
    word = bits.read(32)
    if word > 1:
        raise WireError("archive_bool")
    return bool(word)


def _text(bits, budget, depth):
    """Match the four bounded histories of vrf-decode's FTextTree."""
    if depth >= 16 or not budget[0]:
        raise WireError("text_limit")
    budget[0] -= 1
    flags, history = bits.read(32), bits.read(8)
    node = {"flags": flags, "history": history}
    if history == 255:
        if flags or bits.read(32):
            raise WireError("empty_text")
        return dict(node, kind="empty")
    if history == 11:
        if bits.read(1):
            raise WireError("table_name")
        name = _inline(bits, text=True)
        return dict(node, kind="string_table", table={"name": name.text, "number": name.number},
                    key=_string(bits, text=True))
    if history == 4:
        if bits.read(8) != 3:
            raise WireError("number_source")
        number = _finite(struct.unpack("<d", bits.take_bytes(64))[0])
        options = None
        if _archive_bool(bits):
            options = dict(always_sign=_archive_bool(bits), use_grouping=_archive_bool(bits),
                           rounding_mode=struct.unpack("b", bits.take_bytes(8))[0],
                           minimum_integral_digits=bits.i32(), maximum_integral_digits=bits.i32(),
                           minimum_fractional_digits=bits.i32(), maximum_fractional_digits=bits.i32())
        return dict(node, kind="as_number", source={"tag": 3, "double": number}, format=options,
                    culture=_string(bits, text=True))
    if history != 3:
        raise WireError("text_history")
    source = _text(bits, budget, depth + 1)
    count = bits.i32()
    if not 0 <= count <= min(128, budget[0]):
        raise WireError("text_arguments")
    budget[0] -= count
    args = []
    for _ in range(count):
        name, tag = _string(bits, text=True), bits.read(8)
        if tag == 0:
            item = {"bits_u64": str(bits.read(64))}
        elif tag == 4:
            item = _text(bits, budget, depth + 1)
        else:
            raise WireError("text_tag")
        args.append(dict(name=name, tag=tag, value=item))
    return dict(node, kind="format", source=source, arguments=args)


def read(kind, bits):
    """Consume one exact child window, keeping indexed and inline names distinct."""
    if not isinstance(bits, ExactBits) or not isinstance(kind, str):
        raise WireError("scalar_scope")
    if kind in _NUMBERS:
        fmt = _NUMBERS[kind]
        value, = struct.unpack(fmt, bits.take_bytes(8 * struct.calcsize(fmt)))
        if kind.startswith("f"):
            _finite(value)
    elif kind in _CODES:
        value = bits.read(_CODES[kind])
    elif kind == "flag":
        value = bool(bits.read(1))
    elif kind in ("ref", "packed"):
        value = bits.packed()
    elif kind == "word":
        value = bits.take_bytes(32)
    elif kind == "name":
        value = Name(bits.packed(), None, None) if bits.read(1) else _inline(bits)
    elif kind == "attribute_path":
        if bits.i32() != 1 or bits.read(1):
            raise WireError("attribute_path")
        length = bits.i32()
        if not 2 <= length <= 1024:
            raise WireError("attribute_length")
        data = bits.take_bytes(length * 8)
        if data[-1] or 0 in data[:-1] or bits.i32():
            raise WireError("attribute_segment")
        owner = bits.packed()
        if not owner & 1:
            raise WireError("attribute_owner")
        try:
            value = AttributePath(data[:-1].decode("utf-8"), owner)
        except UnicodeError as exc:
            raise WireError("attribute_encoding") from exc
    elif kind in ("string", "tagged"):
        if kind == "tagged" and not bits.read(1):
            raise WireError("string_tag")
        value = _string(bits)
    elif kind in ("subject", "unique_subject"):
        if kind == "unique_subject" and bits.take_bytes(80) != b"\xf8\x05\0\0\0Riot\0":
            raise WireError("subject_envelope")
        if (bits.i32() != 37 or not re.fullmatch(
                rb"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}\0", bits.take_bytes(296))):
            raise WireError("subject_shape")
        value = None
    elif kind == "text":
        value = _text(bits, [256], 0)
    elif kind in ("vector", "triple"):
        value = tuple(map(_finite, struct.unpack("<ddd", bits.take_bytes(192))))
    elif kind in _QUANTIZED:
        value = _quantized(bits, _QUANTIZED[kind])
    elif kind == "normal":
        value = tuple((bits.read(16) - 32768) / 32767 for _ in range(3))
    elif kind == "rotation":
        value = tuple(bits.read(16) * (360 / 65536) if bits.read(1) else 0.0 for _ in range(3))
    else:
        raise WireError("scalar_kind")
    bits.finish()
    return value


def decode(kind, raw, bit_count):
    """Read a zero-padded complete scalar window with a known declaration."""
    return read(kind, window(raw, bit_count))


def delta(raw, bit_count, root, resolve, *, resize=False):
    """Read a declared array. Only measured resize-only forms accept a second zero."""
    return read_delta(window(raw, bit_count), root, resolve, resize=resize)


def read_delta(bits, root, resolve, *, resize=False):
    """Read a bounded child window. The resolver can return array, resize, empty,
    opaque, point (a potentially non-finite vector), or any scalar kind."""
    if (not isinstance(bits, ExactBits) or not isinstance(root, Field)
            or type(root.handle) is not int or not 0 <= root.handle < 2**32
            or type(root.checksum) is not int or not 0 < root.checksum < 2**32
            or type(resize) is not bool or bits.remaining() >= 2**32):
        raise WireError("array_scope")
    start = bits.pos
    members_left = 65536
    text_bytes = 16 * 1024 * 1024

    def walk(r, parent, allow_resize, depth):
        nonlocal members_left, text_bytes
        capacity = r.packed()
        if depth >= 12 or capacity > MAX_ELEMENTS:
            raise WireError("array_limit")
        edits = []
        while index := r.packed():
            if index > capacity or (edits and index - 1 <= edits[-1].index):
                raise WireError("array_index")
            members = []
            while key := r.packed():
                h = key - 1
                if (not members_left or len(members) >= MAX_FIELDS
                        or (members and h <= members[-1].field.handle)):
                    raise WireError("array_member")
                members_left -= 1
                spec = resolve(parent, h)
                if spec is None:
                    raise WireError("array_declaration")
                crc, kind = spec
                if type(crc) is not int or not 0 < crc < 2**32:
                    raise WireError("array_checksum")
                f = Field(h, crc)
                width = r.packed()
                offset = r.pos - start
                sub = r.take(width)
                if kind in ("array", "resize"):
                    v = walk(sub, f, kind == "resize", depth + 1)
                elif kind == "point" and width == 192:
                    v = struct.unpack("<ddd", sub.take_bytes(192))
                    if all(map(math.isfinite, v)):
                        kind = "vector"
                    else:
                        kind, v = "opaque", None
                elif (kind == "empty" and not width) or (kind == "opaque" and width):
                    v = None
                else:
                    if kind in ("name", "string", "tagged", "text", "attribute_path"):
                        text_bytes -= (width + 7) // 8
                        if text_bytes < 0:
                            raise WireError("array_text_limit")
                    v = read(kind, sub)
                members.append(Member(f, offset, width, kind, v))
            if not members:
                raise WireError("empty_edit")
            edits.append(Edit(index - 1, tuple(members)))
        if capacity and not edits and (not allow_resize or r.packed()):
            raise WireError("array_resize")
        r.finish()
        return Delta(capacity, tuple(edits))

    return walk(bits, root, resize, 0)
