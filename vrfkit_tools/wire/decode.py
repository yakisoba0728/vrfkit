"""Exact replicated field decoders. Wire scale and exported units remain separate."""
from __future__ import annotations

import math
import struct

from .bits import Bits as Cursor
from .bits import WireError

FTEXT_MAX_DEPTH = 16
FTEXT_MAX_ARGUMENTS = 128
FTEXT_DIGITS = ("minimum_integral_digits", "maximum_integral_digits",
                "minimum_fractional_digits", "maximum_fractional_digits")
FIXED = {
    "Byte": (8, "<B", "value_i64"),
    "UInt32": (32, "<I", "value_i64"),
    "Int32": (32, "<i", "value_i64"),
    "Double": (64, "<d", "value_f64"),
    "Float": (32, "<f", "value_f64"),
    "VectorDouble": (192, "<3d", "value_str"),
}
TYPED_COLUMNS = {
    **{name: spec[-1] for name, spec in FIXED.items()},
    **dict.fromkeys(("ObjectNetGuid", "EnumByte", "EnumRemainingBits"), "value_i64"),
    **dict.fromkeys(("FName", "FString", "FTextTree", "UniqueNetIdRepl", "RotationShort", "VectorNetQuantize100",
                     "RepMovementShort", "RepMovementByte", "RepMovementStationary"), "value_str"),
    "Bool": "value_bool",
}


class Bits(Cursor):
    __slots__ = ()
    TRUNCATED = OVERRUN = "truncated payload: read past the end of the payload"
    PACKED_OVERFLOW = "overflowing IntPacked"
    PACKED_UNTERMINATED = "runaway IntPacked"

    def __init__(self, raw: bytes, bit_count: int):
        if not isinstance(raw, (bytes, memoryview, bytearray)):
            raise WireError("expected binary raw_bits")
        if type(bit_count) is not int or bit_count < 0:
            raise WireError("expected a non-negative integer bit_count")
        payload = bytes(raw)
        required = (bit_count + 7) // 8
        if len(payload) != required:
            raise WireError(f"raw_bits holds {len(payload)} bytes, bit_count {bit_count} needs {required}")
        if bit_count % 8 and payload[-1] >> (bit_count % 8):
            raise WireError("nonzero padding above bit_count")
        super().__init__(payload, bit_count)

    def bits(self, count):
        return self.take_int(count)

    def int_packed(self):
        return self.packed(runaway_first=True)

    def bit(self):
        return bool(self.read(1))

    def ieee(self, width):
        if width not in (32, 64):
            raise WireError("invalid floating precision")
        return struct.unpack("<f" if width == 32 else "<d", self.take_bytes(width))[0]

    def signed(self, width):
        value = self.read(width)
        return value - (1 << width) if value & (1 << (width - 1)) else value

    def boolean(self):
        value = self.read(32)
        if value > 1:
            raise WireError("FText bool must be 0 or 1")
        return bool(value)


def fname(reader: Bits) -> str:
    if reader.bit():
        return str(reader.int_packed())
    label, sequence = reader.fstring(), reader.i32()
    if sequence < 0:
        raise WireError("negative FName instance number")
    return label if not sequence else f"{label}_{sequence - 1}"


def _text(reader: Bits, depth=0):
    if depth >= FTEXT_MAX_DEPTH:
        raise WireError("FText nesting exceeds the depth limit")
    flags, kind = reader.read(32), reader.read(8)
    record = dict(flags=flags, history=kind)
    if kind == 255:
        if flags or reader.read(32):
            raise WireError("FText empty history must have zero flags and zero length")
        return dict(record, kind="empty")
    if kind == 11:
        if reader.bit():
            raise WireError("FText string table name is not inline")
        table = dict(name=reader.fstring(), number=reader.i32())
        if table["number"] < 0:
            raise WireError("negative FText table name number")
        return dict(record, kind="string_table", table=table, key=reader.fstring())
    if kind == 3:
        template = _text(reader, depth + 1)
        n = reader.i32()
        if not 0 <= n <= FTEXT_MAX_ARGUMENTS:
            raise WireError(f"FText argument count {n}")
        arguments = []
        for _ in range(n):
            name, tag = reader.fstring(), reader.read(8)
            if tag == 0:
                value = dict(bits_u64=str(reader.read(64)))
            elif tag == 4:
                value = _text(reader, depth + 1)
            else:
                raise WireError(f"FText argument tag {tag}")
            arguments.append(dict(name=name, tag=tag, value=value))
        return dict(record, kind="format", source=template, arguments=arguments)
    if kind == 4:
        tag = reader.read(8)
        if tag != 3:
            raise WireError(f"FText number source tag {tag}")
        value = reader.ieee(64)
        if not math.isfinite(value):
            raise WireError("FText number is non-finite")
        options = None
        if reader.boolean():
            options = dict(always_sign=reader.boolean(), use_grouping=reader.boolean(), rounding_mode=reader.signed(8))
            options.update((key, reader.i32()) for key in FTEXT_DIGITS)
        return dict(record, kind="as_number", source=dict(tag=tag, double=value), format=options, culture=reader.fstring())
    raise WireError(f"FText history {kind}")


def packed_vector(reader: Bits):
    width, scaled = reader.read(6), reader.bit()
    if width:
        return dict(packed=tuple(reader.signed(width) for _ in range(3)), scaled=scaled)
    xyz = tuple(reader.ieee(64 if scaled else 32) for _ in range(3))
    if not all(map(math.isfinite, xyz)):
        raise WireError("non-finite packed vector component")
    return dict(floats=xyz)


def units(vector, scale=1):
    if "floats" in vector:
        return vector["floats"]
    divisor = scale if vector["scaled"] else 1
    return tuple(component / divisor for component in vector["packed"])


def rotation(reader: Bits, width: int):
    step = 360.0 / (1 << width)
    return tuple(reader.read(width) * step if reader.bit() else 0.0 for _ in range(3))


def _movement(reader: Bits, width: int):
    flags = reader.read(4)
    if not width and flags:
        raise WireError("stationary movement flags")
    location = packed_vector(reader)
    if not width:
        if not location.get("scaled"):
            raise WireError("unmeasured stationary location")
        if reader.read(3):
            raise WireError("stationary rotation component present")
        orientation = (0.0, 0.0, 0.0)
    else:
        orientation = rotation(reader, width)
    start = reader.pos
    speed = packed_vector(reader)
    if not width and (reader.pos - start != 10 or speed != {"scaled": True, "packed": (0, 0, 0)}):
        raise WireError("unmeasured stationary velocity")
    angular = units(packed_vector(reader)) if flags & 2 else None
    return dict(location=location, rotation=orientation, linear_velocity=units(speed), angular_velocity=angular,
                simulated_physics_sleep=bool(flags & 1), rep_physics=bool(flags & 2),
                server_frame=reader.int_packed() if flags & 4 else None,
                server_physics_handle=reader.int_packed() if flags & 8 else None)


def movement_layouts(raw, bit_count):
    interpretations = {}
    for typ in ("RepMovementByte", "RepMovementShort"):
        try:
            interpretations[typ] = decode_exact(raw, bit_count, typ)
        except ValueError:
            continue
    return interpretations


def _variable(reader, type_name):
    match type_name:
        case "ObjectNetGuid":
            return reader.int_packed()
        case "Bool":
            return reader.bit()
        case "EnumByte":
            if not 1 <= reader.remaining() <= 8:
                raise WireError("EnumByte is not 1..8 bits")
            return reader.read(reader.remaining())
        case "EnumRemainingBits":
            if reader.remaining() > 32:
                raise WireError("EnumRemainingBits wider than 32 bits")
            return reader.read(reader.remaining())
        case "FString":
            return reader.fstring()
        case "FName":
            return fname(reader)
        case "FTextTree":
            return _text(reader)
        case "UniqueNetIdRepl":
            return dict(prefix=reader.read(8), type=reader.fstring(), id=reader.fstring())
        case "RotationShort":
            return rotation(reader, 16)
        case "VectorNetQuantize100":
            return units(packed_vector(reader), 100)
        case "RepMovementByte" | "RepMovementShort" | "RepMovementStationary":
            return _movement(reader, {"RepMovementByte": 8, "RepMovementShort": 16, "RepMovementStationary": 0}[type_name])
        case _:
            raise WireError("unsupported evidence type")


def decode_exact(raw: bytes | None, bit_count: int, type_name: str):
    reader = Bits(raw if raw is not None else b"", bit_count)
    if type_name in FIXED:
        width, fmt, _ = FIXED[type_name]
        if width != bit_count:
            raise WireError(f"{type_name} is not {width} bits")
        result = struct.unpack(fmt, reader.raw)
        if not all(map(math.isfinite, result)):
            raise WireError(f"{type_name} is non-finite")
        return result[0] if len(result) == 1 else result
    result = _variable(reader, type_name)
    if reader.remaining():
        raise WireError(f"{type_name} leaves {reader.remaining()} residual bits")
    return result
