"""Validate proposed overlay types directly against exported raw field bits.

An evidence tool, not type inference. Usage:
    python tools/validate_type_evidence.py EXPORT_OR_PARENT EVIDENCE.json [--compare-typed]

EVIDENCE is ``[{"group": ..., "field": ..., "type": ...[, "checksum": u32]}]``
or ``scoped_type_evidence.json`` (see `load_specifications`). Every matching
payload must be consumed exactly, carry zero padding above ``bit_count`` and
hold finite floats; the report gives widths and value ranges so a reviewer
can reject a decodable but implausible type. UInt32 is read unsigned: an
Int32 reading of the same bits passes the width check and is still wrong.
EnumByte takes its 1..8-bit width from the payload. A ReplicatedMovement
location's scale is not on the wire, so ``--compare-typed`` accepts it at /100
or /1 and reports which (``location_scales``); the level each class must have
is pinned by the Rust test
``every_rep_movement_entry_carries_its_measured_location_level``.

The decoders follow Unreal's wire layouts, not the Rust readers, so the two
can disagree. A directory is searched recursively, skipping the leftovers of
an interrupted ``vrfkit export`` (see export_scan.py) and refusing a table
with no ``manifest.json`` beside it; a table file or ``--export-id`` is read
as given.

The report's ``status`` is ``pass`` or ``fail``, matching the exit code. With
``--output``, a run that does not finish leaves ``incomplete`` or ``error``
there, with no counts. An existing ``--output`` is replaced only if it parses
as one of this tool's reports. Input that cannot be used -- a missing export
root, no finished field table, an unreadable or malformed specification --
is one ``error:`` line on stderr and exit 2, like the argument refusals.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import struct
import sys
from collections import Counter, defaultdict
from contextlib import closing
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

import wire_bits
from atomic_io import (EXPORT_FILENAMES, InvalidOutputError, atomic_write_text, console, display_text, is_file,
                       output_entry, path_exists, path_lexists, refuse_input_path, require_regular_output,
                       strict_json_loads, walk_directories)
from export_scan import generated_ancestor, is_u32, leftover_note, skipped_report


def _signed(value: int, width: int) -> int:
    """Two's-complement sign extension of a `width`-bit field."""
    sign = 1 << (width - 1)
    return (value ^ sign) - sign


class Bits(wire_bits.Bits):
    """`wire_bits.Bits` over exactly ``bit_count`` bits of one payload, with this
    tool's rejection reasons and the one extra rule below.

    Reading past ``bit_count`` raises, and so does nonzero padding above it:
    the exporter zero-fills it, so a set bit means the window is not the one
    the type describes.
    """

    TRUNCATED = OVERRUN = "truncated payload: read past the end of the payload"
    PACKED_OVERFLOW = "overflowing IntPacked"
    PACKED_UNTERMINATED = "runaway IntPacked"

    def __init__(self, raw: bytes, bit_count: int):
        if not isinstance(raw, bytes):
            if not isinstance(raw, (bytearray, memoryview)):
                raise ValueError("expected binary raw_bits")
            raw = bytes(raw)
        if type(bit_count) is not int or bit_count < 0:
            raise ValueError("expected a non-negative integer bit_count")
        if len(raw) != (bit_count + 7) // 8:
            raise ValueError(f"raw_bits holds {len(raw)} bytes, bit_count {bit_count} needs {(bit_count + 7) // 8}")
        if bit_count % 8 and raw[-1] >> (bit_count % 8):
            raise ValueError("nonzero padding above bit_count")
        super().__init__(raw, bit_count)

    def bits(self, count: int) -> int:
        """`read` without its 64-bit cap: a member of any width is read whole."""
        if count < 0 or count > self.remaining():
            raise wire_bits.WireError(self.TRUNCATED)
        return self._next(count)

    def int_packed(self) -> int:
        """``SerializeIntPacked``, at most 32 bits. Unlike `packed`, a fifth
        byte that still continues is `runaway` even when it also overflows."""
        return self.packed(runaway_first=True)

    def bit(self) -> bool:
        return bool(self.read(1))

    def ieee(self, size: int) -> float:
        """A little-endian float of 32 or 64 bits."""
        return struct.unpack("<f" if size == 32 else "<d", self.bits(size).to_bytes(size // 8, "little"))[0]

    def serialized_int(self, max_value: int) -> int:
        """``FBitReader::SerializeInt``; a maximum under 2 has no bits to read."""
        return self.serialize_int(max_value) if max_value >= 2 else 0


def fname(reader: Bits) -> str:
    """An isHardcoded bit, then an IntPacked index (its decimal string) or an
    FString and an instance number N (N > 0 renders ``name_{N-1}``)."""
    if reader.bit():
        return str(reader.int_packed())
    name = reader.fstring()
    number = _signed(reader.bits(32), 32)
    if number < 0:
        raise ValueError("negative FName instance number")
    return name if number == 0 else f"{name}_{number - 1}"


#: Nesting limit shared with the Rust tree reader; deeper input is refused.
FTEXT_MAX_DEPTH = 16
#: A format history's argument count must lie in 0..=this, as in Rust.
FTEXT_MAX_ARGUMENTS = 128
#: The four digit members of FNumberFormattingOptions, in wire order after its
#: two bools and rounding byte.
FTEXT_DIGITS = ("minimum_integral_digits", "maximum_integral_digits",
                "minimum_fractional_digits", "maximum_fractional_digits")


def _ftext_bool(reader: Bits) -> bool:
    """An archive bool: a whole u32 that must be 0 or 1."""
    value = reader.bits(32)
    if value not in (0, 1):
        raise ValueError(f"FText bool is {value}, not 0 or 1")
    return bool(value)


def _ftext_tree(reader: Bits, depth: int = 0) -> dict:
    """``FText``: u32 flags, a history byte and the history (255 empty, 11
    string table, 3 argument format, 4 as-number with a double source), in
    the shape of the exporter's JSON."""
    if depth >= FTEXT_MAX_DEPTH:
        raise ValueError("FText nesting exceeds the depth limit")
    flags = reader.bits(32)
    history = reader.bits(8)
    if history == 255:
        if flags != 0 or reader.bits(32) != 0:
            raise ValueError("FText empty history must have zero flags and zero length")
        return {"flags": flags, "history": 255, "kind": "empty"}
    if history == 11:
        if reader.bit():
            raise ValueError("FText string table name is not inline")
        name = reader.fstring()
        number = _signed(reader.bits(32), 32)
        if number < 0:
            raise ValueError("negative FText table name number")
        key = reader.fstring()
        return {"flags": flags, "history": 11, "kind": "string_table",
                "table": {"name": name, "number": number}, "key": key}
    if history == 3:
        source = _ftext_tree(reader, depth + 1)
        count = _signed(reader.bits(32), 32)
        if not 0 <= count <= FTEXT_MAX_ARGUMENTS:
            raise ValueError(f"FText argument count {count}")
        arguments = []
        for _ in range(count):
            name = reader.fstring()
            tag = reader.bits(8)
            if tag == 0:
                value = {"bits_u64": str(reader.bits(64))}
            elif tag == 4:
                value = _ftext_tree(reader, depth + 1)
            else:
                raise ValueError(f"FText argument tag {tag}")
            arguments.append({"name": name, "tag": tag, "value": value})
        return {"flags": flags, "history": 3, "kind": "format", "source": source,
                "arguments": arguments}
    if history == 4:
        tag = reader.bits(8)
        if tag != 3:
            raise ValueError(f"FText number source tag {tag}")
        number = reader.ieee(64)
        if not math.isfinite(number):
            raise ValueError("FText number is non-finite")
        options = None
        if _ftext_bool(reader):
            options = {"always_sign": _ftext_bool(reader), "use_grouping": _ftext_bool(reader),
                       "rounding_mode": _signed(reader.bits(8), 8)}
            for member in FTEXT_DIGITS:
                options[member] = _signed(reader.bits(32), 32)
        culture = reader.fstring()
        return {"flags": flags, "history": 4, "kind": "as_number",
                "source": {"tag": 3, "double": number}, "format": options, "culture": culture}
    raise ValueError(f"FText history {history}")


def _packed_vector(reader: Bits) -> dict:
    """``ReadPackedVector``: a SerializeInt(128) header whose low six bits are
    the component width and whose seventh says "scaled"; width 0 falls back to
    three floats, doubles when scaled. Returned unscaled (``{"packed": ints,
    "scaled": flag}`` or ``{"floats": values}``): the scale is the reader's.
    """
    header = reader.bits(7)  # SerializeInt(128) always consumes exactly seven bits.
    width, scaled = header & 63, bool(header >> 6)
    if width:  # one read for all three components: they are the hot path
        word = reader.bits(3 * width)
        mask = (1 << width) - 1
        return {"packed": (_signed(word & mask, width), _signed(word >> width & mask, width),
                           _signed(word >> 2 * width, width)), "scaled": scaled}
    parts = tuple(reader.ieee(64 if scaled else 32) for _ in range(3))
    if not all(math.isfinite(p) for p in parts):
        raise ValueError("non-finite packed vector component")
    return {"floats": parts}


def _unit_scale(vector: dict) -> tuple[float, float, float]:
    """A packed vector in whole units."""
    if "floats" in vector:
        return vector["floats"]
    return tuple(map(float, vector["packed"]))


def _vector_net_quantize100(reader: Bits) -> tuple[float, float, float]:
    """``FVector_NetQuantize100``: the type names its scale, hundredths."""
    vector = _packed_vector(reader)
    if vector.get("scaled"):
        return tuple(p / 100 for p in vector["packed"])
    return _unit_scale(vector)


def _rotator(reader: Bits, width: int) -> tuple[float, float, float]:
    """A rotator: one presence bit per component, then `width` bits if set."""
    return tuple(
        reader.bits(width) * 360.0 / (1 << width) if reader.bit() else 0.0
        for _ in range(3)
    )


def _rep_movement(reader: Bits, rotation_bits: int, prefix=None) -> dict:
    """``FRepMovement::NetSerialize``, in wire order."""
    flags, location = prefix or (reader.bits(4), _packed_vector(reader))
    # The largest numerator after cancelling powers of two is 45 * 65535.
    # Both angle grids are represented exactly even at f32 precision.
    rotation = _rotator(reader, rotation_bits)
    velocity = _unit_scale(_packed_vector(reader))
    return {
        "linear_velocity": velocity,
        "angular_velocity": _unit_scale(_packed_vector(reader)) if flags & 2 else None,
        "location": location,
        "rotation": rotation,
        "simulated_physics_sleep": bool(flags & 1),
        "rep_physics": bool(flags & 2),
        "server_frame": reader.int_packed() if flags & 4 else None,
        "server_physics_handle": reader.int_packed() if flags & 8 else None,
    }


def movement_layouts(raw, bit_count):
    """Read-only exact movement interpretations, byte first. Share only common bits."""
    try:
        reader = Bits(b"" if raw is None else raw, bit_count)
        prefix = reader.bits(4), _packed_vector(reader)
        start = reader.pos
        # Three zero presence bits consume no angles. An explicitly sent
        # angle of zero still consumes its width and must try both readers.
        absent = reader.bits(3) == 0
    except ValueError:
        return {}
    exact = {}
    for name, width in (("RepMovementByte", 8), ("RepMovementShort", 16)):
        reader.pos = start
        try:
            value = _rep_movement(reader, width, prefix)
        except ValueError:
            continue
        if not reader.remaining():
            exact[name] = value
            if absent:
                exact["RepMovementShort"] = value
                break
    return exact


def _stationary_movement(reader: Bits) -> dict:
    """The observed width-independent subset, including the exact velocity form."""
    if reader.bits(4):
        raise ValueError("stationary movement flags")
    location = _packed_vector(reader)
    if not location.get("scaled"):
        raise ValueError("unmeasured stationary location")
    if reader.bits(3):
        raise ValueError("stationary rotation component present")
    start = reader.remaining()
    velocity = _packed_vector(reader)
    if start - reader.remaining() != 10 or velocity != {"scaled": True, "packed": (0, 0, 0)}:
        raise ValueError("unmeasured stationary velocity")
    return {
        "linear_velocity": _unit_scale(velocity), "angular_velocity": None,
        "location": location, "rotation": (0., 0., 0.),
        "simulated_physics_sleep": False, "rep_physics": False,
        "server_frame": None, "server_physics_handle": None,
    }


def _f32(value: float) -> float:
    return struct.unpack("<f", struct.pack("<f", value))[0]


def _exported_rep_movement(text: str) -> dict:
    """The exporter's ``value_str`` JSON in the shape ``_rep_movement`` returns."""
    def vector(values, axes=("x", "y", "z")):
        if (not isinstance(values, dict) or values.keys() != set(axes)
                or any(type(v) not in (int, float) for v in values.values())):
            raise ValueError("invalid movement vector")
        return tuple(values[axis] for axis in axes)

    obj = strict_json_loads(text)
    flags = ("simulated_physics_sleep", "rep_physics")
    counters = ("server_frame", "server_physics_handle")
    if (not isinstance(obj, dict)
            or obj.keys() != {"linear_velocity", "angular_velocity", "location", "rotation", *flags, *counters}
            or any(type(obj[k]) is not bool for k in flags)
            or any(obj[k] is not None and type(obj[k]) is not int for k in counters)):
        raise ValueError("invalid movement members")
    for name in ("linear_velocity", "location", "angular_velocity"):
        if name != "angular_velocity" or obj[name] is not None:
            obj[name] = vector(obj[name])
    obj["rotation"] = tuple(map(_f32, vector(obj["rotation"], ("pitch", "yaw", "roll"))))
    return obj


def _enum_byte(reader: Bits) -> int:
    if not 1 <= reader.remaining() <= 8:
        raise ValueError("EnumByte is not 1..8 bits")
    return reader.bits(reader.remaining())


def _enum_remaining_bits(reader: Bits) -> int:
    if reader.remaining() > 32:
        raise ValueError("EnumRemainingBits wider than 32 bits")
    return reader.bits(reader.remaining())


def _unique_net_id_repl(reader: Bits) -> dict:
    """``FUniqueNetIdRepl``: an 8-bit prefix, then the type and id FStrings."""
    prefix = reader.bits(8)
    type_name = reader.fstring()
    id_value = reader.fstring()
    return {"prefix": prefix, "type": type_name, "id": id_value}


#: Byte-aligned types: exact width, struct format, exported column.
FIXED = {"Byte": (8, "<B", "value_i64"), "Int32": (32, "<i", "value_i64"),
         "UInt32": (32, "<I", "value_i64"), "Float": (32, "<f", "value_f64"),
         "Double": (64, "<d", "value_f64"), "VectorDouble": (192, "<3d", "value_str")}
#: Types read with `Bits`: decoder, exported column.
BIT_LEVEL_TYPES = {
    "Bool": (Bits.bit, "value_bool"),
    "FString": (Bits.fstring, "value_str"),
    "ObjectNetGuid": (Bits.int_packed, "value_i64"),
    "EnumByte": (_enum_byte, "value_i64"),
    "EnumRemainingBits": (_enum_remaining_bits, "value_i64"),
    "FName": (fname, "value_str"),
    "FTextTree": (_ftext_tree, "value_str"),
    "UniqueNetIdRepl": (_unique_net_id_repl, "value_str"),
    "RotationShort": (lambda reader: _rotator(reader, 16), "value_str"),
    "VectorNetQuantize100": (_vector_net_quantize100, "value_str"),
    "RepMovementByte": (lambda reader: _rep_movement(reader, 8), "value_str"),
    "RepMovementShort": (lambda reader: _rep_movement(reader, 16), "value_str"),
    "RepMovementStationary": (_stationary_movement, "value_str"),
}
#: Every supported evidence type, and the column its exported value lives in.
TYPED_COLUMNS = {name: spec[-1] for table in (FIXED, BIT_LEVEL_TYPES) for name, spec in table.items()}


def decode_exact(raw: bytes | None, bit_count: int, type_name: str):
    """Decode one value while requiring the declared payload width."""
    # A zero-bit payload is exported as null.
    reader = Bits(b"" if raw is None else raw, bit_count)
    if type_name in FIXED:
        width, fmt, _column = FIXED[type_name]
        if bit_count != width:
            raise ValueError(f"{type_name} is not {width} bits")
        value = struct.unpack(fmt, reader.raw)
        if not all(map(math.isfinite, value)):
            raise ValueError(f"{type_name} is non-finite")
        return value if len(value) > 1 else value[0]
    if type_name not in BIT_LEVEL_TYPES:
        raise ValueError(f"unsupported evidence type {type_name!r}")
    value = BIT_LEVEL_TYPES[type_name][0](reader)
    if reader.remaining():
        raise ValueError(f"{type_name} leaves {reader.remaining()} residual bits")
    return value


#: Location scales a RepMovement comparison accepts, in the order tried.
LOCATION_SCALES = (100, 1)


def rep_movement_location_scale(decoded: dict, exported, *, scales=LOCATION_SCALES) -> str | None:
    """How `exported` renders `decoded`'s location, or None if it does not.

    Every other member must be equal exactly; the location may be the packed
    integers divided by a single scale on all three axes. Pass only the
    declared class scale to check that rendering, including at the origin.
    """
    if not isinstance(exported, dict) or exported.keys() != decoded.keys():
        return None
    if any(decoded[k] != exported[k] for k in decoded if k != "location"):
        return None
    location, got = decoded["location"], exported["location"]
    if "floats" in location:
        return "raw floats" if location["floats"] == got else None
    if not location["scaled"]:
        return "unscaled" if tuple(float(p) for p in location["packed"]) == got else None
    for scale in scales:
        if tuple(p / scale for p in location["packed"]) == got:
            return f"/{scale}"
    return None


def _parse_triple(text, prefix: str):
    if not isinstance(text, str) or not text.startswith(prefix) or not text.endswith(")"):
        return None
    parts = text[len(prefix):-1].split(",")
    if len(parts) != 3:
        return None
    try:
        return tuple(float(part) for part in parts)
    except ValueError:
        return None


def _json_matches(expected, actual):
    """JSON booleans must not alias counters, including inside FText arguments."""
    if isinstance(expected, dict):
        return (isinstance(actual, dict) and actual.keys() == expected.keys()
                and all(_json_matches(value, actual[k]) for k, value in expected.items()))
    if isinstance(expected, list):
        return (isinstance(actual, list) and len(expected) == len(actual)
                and all(_json_matches(x, y) for x, y in zip(expected, actual)))
    # A whole-valued double can be rendered without a decimal point.
    return (type(actual) is type(expected) or type(expected) is float and type(actual) is int) and expected == actual


def exported_matches(type_name: str, exported, decoded) -> bool:
    """Whether the exported column holds the independently decoded value.
    Geometry strings are parsed back into numbers; rotator components are
    compared as f32, whose shortest spelling does not parse back exactly."""
    if type_name in {"VectorNetQuantize100", "VectorDouble"}:
        return _parse_triple(exported, "(") == decoded
    if type_name in {"FTextTree", "UniqueNetIdRepl"}:
        try:
            return isinstance(exported, str) and _json_matches(decoded, strict_json_loads(exported))
        except (TypeError, ValueError):
            return False
    if type_name == "RotationShort":
        parsed = _parse_triple(exported, "rot(")
        if parsed is None:
            return False
        try:
            return all(_f32(a) == _f32(b) for a, b in zip(parsed, decoded))
        except OverflowError:
            return False
    return type(exported) is type(decoded) and exported == decoded


def _example_value(value):
    """Keep evidence of a nonfinite typed scalar in valid JSON diagnostics."""
    if isinstance(value, float) and not math.isfinite(value):
        if math.isnan(value):
            return "NaN"
        return "Infinity" if value > 0 else "-Infinity"
    return value


def _summary(type_name: str, value):
    """The numbers a range check can use: a scalar, or a vector's components.
    None for ReplicatedMovement, whose location has more than one scale."""
    if type_name.startswith("RepMovement"):
        return None
    if isinstance(value, tuple):
        return value
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return value
    return None


def values_match(type_name: str, decoded, exported) -> tuple[bool, str | None]:
    """`(matches, detail)`; detail is a RepMovement row's location scale."""
    if type_name.startswith("RepMovement"):
        scale = rep_movement_location_scale(decoded, exported)
        return scale is not None, scale
    return exported_matches(type_name, exported, decoded), None


def exported_value(row: dict, type_name: str):
    """The exported typed value, in the shape `decode_exact` returns. A
    RepMovement `value_str` that does not parse becomes a marker equal to no
    decoded value: a mismatch, not a stopped run."""
    value = row[TYPED_COLUMNS[type_name]]
    if type_name.startswith("RepMovement") and value is not None:
        try:
            return _exported_rep_movement(value)
        except (ValueError, KeyError, TypeError, OverflowError):
            return {"unparseable value_str": value}
    return value


class InputError(ValueError):
    """An export root or specification this tool cannot use: reported as one
    line with exit 2, not a traceback. A ValueError, so callers that caught
    the earlier errors still do."""


def parquet_files(root: Path, export_ids=None, skipped=None):
    """Yield the field tables to read below `root`, filtering only a recursive
    search (see the module docstring); skipped directories go into `skipped`
    when one is given."""
    if is_file(root):
        yield root
        return
    names = ("fields.parquet", "checkpoint_fields.parquet")
    if export_ids:
        for export_id in dict.fromkeys(export_ids):
            tables = [root / export_id / name for name in names
                      if path_exists(root / export_id / name)]
            if not tables:
                raise InputError(f"--export-id {export_id}: no field table in {root / export_id}")
            yield from tables
        return
    # Preserve the order of the two rglobs, including their failure examples.
    # From Python 3.12, rglob matches every direct child before descending.
    discovered = {}
    for directory, entries, children in walk_directories(root):
        discovered[directory] = {name: path for path in entries
                                 if (name := os.path.normcase(path.name)) in names}
        if sys.version_info >= (3, 12):
            discovered.update(dict.fromkeys(children))
    for name in names:
        for files in discovered.values():
            if name not in files:
                continue
            path = files[name]
            # Python 3.11 matched literal names with a target existence check.
            if sys.version_info < (3, 12) and not path_exists(path):
                continue
            leftover = generated_ancestor(path, root)
            if leftover is not None:
                if skipped is not None:
                    skipped.add(leftover)
                continue
            if not is_file(path.parent / "manifest.json"):
                raise InputError(
                    f"{path} has no manifest.json beside it; vrfkit writes the manifest last, "
                    "so this is not a finished export (an interrupted export or a partial copy)")
            yield path


def spec_rows(table: pa.Table, groups: pa.Array, fields: pa.Array) -> pa.Table:
    """The rows whose group is in `groups` AND whose field is in `fields`, in
    order: a superset of the specified pairs, which `validate` then resolves
    exactly, that keeps a specified group's other fields out of Python."""
    return table.filter(_spec_mask(table, groups, fields))


def _spec_mask(batch, groups, fields):
    return pc.and_(wire_bits.text_mask(batch, "group_path", pc.is_in, groups),
                   wire_bits.text_mask(batch, "field_name", pc.is_in, fields))


def check_specifications(specifications: list[dict]) -> dict:
    """`{(group, field, checksum or None): type}`; a malformed, duplicate or
    scoped-beside-unscoped entry raises."""
    if not isinstance(specifications, list):
        raise InputError('evidence specification must be a list of entries or {"entries": [...]}')
    if not specifications:
        raise InputError("evidence specification is empty")
    for spec in specifications:
        if (not isinstance(spec, dict)
                or set(spec) not in ({"group", "field", "type"}, {"group", "field", "type", "checksum"})
                or not isinstance(spec["group"], str) or not isinstance(spec["field"], str)
                or not spec["group"] or not spec["field"]):
            raise InputError(f"invalid evidence specification: {spec!r}")
        if "checksum" in spec and (type(spec["checksum"]) is not int or not 0 < spec["checksum"] <= 0xFFFFFFFF):
            raise InputError("checksum scope must be a nonzero u32")
        if not isinstance(spec["type"], str) or spec["type"] not in TYPED_COLUMNS:
            raise InputError(f"unsupported evidence type: {spec['type']!r}")
    expected = {(s["group"], s["field"], s.get("checksum")): s["type"] for s in specifications}
    if len(expected) != len(specifications):
        raise InputError("duplicate group/field specification")
    for group, field, checksum in expected:
        if checksum is not None and (group, field, None) in expected:
            raise InputError("overlapping scoped and unscoped specification")
    if len({_label(key) for key in expected}) != len(expected):
        raise InputError("duplicate evidence report label")
    return expected


def _label(key: tuple) -> str:
    group, field, checksum = key
    suffix = f"::checksum={checksum}" if checksum is not None else ""
    return f"{group}::{field}{suffix}"


class _Evidence:
    """What the matched rows accumulate: counts, widths, ranges and failures."""

    def __init__(self, expected: dict, compare_typed: bool):
        self.expected = {key: (_label(key), typ) for key, typ in expected.items()}
        self.pairs = {(group, name) for group, name, _ in expected}
        self.compare_typed = compare_typed
        self.counts = Counter()
        self.widths = defaultdict(Counter)
        self.wire_keys = defaultdict(Counter)
        self.minima, self.maxima = {}, {}
        self.failures = []
        self.failure_count = 0
        self.failure_counts = Counter()
        self.mismatch_count = 0
        self.mismatch_examples = []
        self.location_scales = defaultdict(Counter)

    def add(self, path: Path, row: dict) -> None:
        """One row, ignored unless a specification names it."""
        group, name, checksum = row["group_path"], row["field_name"], row["compatible_checksum"]
        if (group, name) not in self.pairs:
            return
        if checksum is not None and not is_u32(checksum):
            raise InputError(f"{path}: invalid compatible_checksum")
        spec = self.expected.get((group, name, checksum)) or self.expected.get((group, name, None))
        if spec is None:
            return
        label, type_name = spec
        handle = row["handle"]
        if not is_u32(handle):
            raise InputError(f"{path}: invalid handle")
        bit_count = row["bit_count"]
        if type(bit_count) is not int or bit_count < 0:
            raise InputError(f"{path}: expected a non-negative integer bit_count")
        if row["raw_bits"] is not None and not isinstance(row["raw_bits"], bytes):
            raise InputError(f"{path}: expected binary raw_bits")
        if self.compare_typed:
            column = TYPED_COLUMNS[type_name]
            if row[column] is not None and type(row[column]) not in (int, bool, float, str):
                raise InputError(f"{path}: expected a scalar in {column}")
        self.counts[label] += 1
        self.widths[label][bit_count] += 1
        self.wire_keys[label][handle, checksum, bit_count] += 1
        try:
            value = decode_exact(row["raw_bits"], bit_count, type_name)
            if self.compare_typed:
                self._compare(path, label, type_name, value, row)
            self._range(label, _summary(type_name, value))
        except ValueError as exc:
            self.failure_count += 1
            self.failure_counts[label] += 1
            if len(self.failures) < 32:
                self.failures.append({"file": str(path), "field": label, "error": str(exc)})

    def _compare(self, path: Path, label: str, type_name: str, value, row: dict) -> None:
        matched, detail = values_match(type_name, value, exported_value(row, type_name))
        extra = [key for key in ("value_i64", "value_f64", "value_bool", "value_str")
                 if row[key] is not None and key != TYPED_COLUMNS[type_name]]
        if extra:
            matched, detail = False, None
        if detail is not None:
            self.location_scales[label][detail] += 1
        if not matched:
            self.mismatch_count += 1
            if len(self.mismatch_examples) < 32:
                self.mismatch_examples.append({
                    "file": str(path), "field": label, "decoded": value,
                    "exported": _example_value(row[TYPED_COLUMNS[type_name]]),
                    "unexpected_columns": extra,
                })

    def _range(self, label: str, summary) -> None:
        if isinstance(summary, tuple):
            self.minima[label] = tuple(map(min, self.minima.get(label, summary), summary))
            self.maxima[label] = tuple(map(max, self.maxima.get(label, summary), summary))
        elif summary is not None:
            self.minima[label] = min(self.minima.get(label, summary), summary)
            self.maxima[label] = max(self.maxima.get(label, summary), summary)

    def fields(self) -> dict:
        return {
            label: {
                "rows": count,
                "widths": dict(sorted(self.widths[label].items())),
                "wire_keys": dict(sorted((f"handle={h},checksum={c},bits={w}", n)
                                         for (h, c, w), n in self.wire_keys[label].items())),
                **({"min": self.minima[label], "max": self.maxima[label]} if label in self.minima else {}),
                **({"location_scales": dict(sorted(self.location_scales[label].items()))}
                   if label in self.location_scales else {}),
            }
            for label, count in sorted(self.counts.items())
        }


def validate(export_root: Path, specifications: list[dict], export_ids=None, compare_typed=False) -> dict:
    if not path_exists(export_root):
        raise InputError(f"export root does not exist: {export_root}")
    expected = check_specifications(specifications)
    skipped = set()
    paths = list(parquet_files(export_root, export_ids, skipped))
    if not paths:
        raise InputError(f"no field parquet files below {export_root}{leftover_note(skipped)}")
    wanted_groups = pa.array(sorted({group for group, _field, _checksum in expected}))
    wanted_fields = pa.array(sorted({field for _group, field, _checksum in expected}))
    columns = ["group_path", "field_name", "handle", "compatible_checksum", "bit_count", "raw_bits"]
    if compare_typed:
        columns += ["value_str", "value_i64", "value_f64", "value_bool"]
    evidence = _Evidence(expected, compare_typed)

    def mask(batch):
        return _spec_mask(batch, wanted_groups, wanted_fields)

    for path in paths:
        try:
            with closing(wire_bits.iter_selected(path, columns, mask, require_columns=True)) as rows:
                for _, row in rows:
                    evidence.add(path, row)
        except (KeyError, pa.ArrowException, OSError, UnicodeDecodeError) as exc:
            raise InputError(f"cannot read field table {path}: {exc}") from exc
    return {
        "fields": evidence.fields(),
        "missing": [_label(key) for key in expected if not evidence.counts[_label(key)]],
        "failure_count": evidence.failure_count,
        "failure_counts": dict(sorted(evidence.failure_counts.items())),
        "failure_examples": evidence.failures,
        # null: not compared, which 0 would hide.
        "typed_mismatch_count": evidence.mismatch_count if compare_typed else None,
        "typed_mismatch_examples": evidence.mismatch_examples,
        "skipped_generated_dirs": skipped_report(skipped),
        "parquet_files": len(paths),
    }


def load_specifications(path: Path) -> list[dict]:
    """A specification list, or `scoped_type_evidence.json` (`{"entries":
    [...]}`), whose RPC parameter group `Class:Function` is exported as group
    `Class_ClassNetCache`, field `Function.field`."""
    return _load_with_digest(path)[0]


def _load_with_digest(path: Path) -> tuple[list[dict], str]:
    """Parse and fingerprint the same snapshot, including its original line endings."""
    try:
        raw = path.read_bytes()
        document = strict_json_loads(raw.decode("utf-8"))
    except OSError as exc:
        raise InputError(f"cannot read evidence specification {path}: {exc.strerror or exc}") from exc
    except ValueError as exc:  # JSONDecodeError, or bytes that are not UTF-8
        raise InputError(f"evidence specification {path} is not valid JSON: {exc}") from exc
    digest = hashlib.sha256(raw).hexdigest()
    if not isinstance(document, dict):
        return document, digest
    entries = document.get("entries")
    if not isinstance(entries, list):
        raise InputError(f'evidence specification {path} is an object without an "entries" list')
    specifications = []
    for entry in entries:
        try:
            group, field = entry["group"], entry["field"]
            if not isinstance(group, str) or not group or not isinstance(field, str) or not field:
                raise InputError(f"invalid scoped evidence name in {path}")
            if ":" in group:
                group, function = group.split(":", 1)
                if not group or not function:
                    raise InputError(f"invalid scoped RPC name in {path}")
                group, field = f"{group}_ClassNetCache", f"{function}.{field}"
            specifications.append({"group": group, "field": field,
                                   "checksum": entry["checksum"], "type": entry["type"]})
        except (KeyError, TypeError) as exc:
            raise InputError(f"invalid scoped evidence entry in {path}: {entry!r}") from exc
    return specifications, digest


REPORT_NAME = "validate_type_evidence"


def is_own_report(path: Path) -> bool:
    """Whether `path` holds a report this tool wrote, so replacing it loses
    nothing a rerun cannot regenerate."""
    try:
        document = strict_json_loads(require_regular_output(path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    if not isinstance(document, dict):
        return False
    if "report" in document:
        return document["report"] == REPORT_NAME
    # Reports written before the marker always had these four members.
    failures = document.get("failure_count")
    return (type(failures) is int and failures >= 0
            and isinstance(document.get("fields"), dict)
            and isinstance(document.get("missing"), list)
            and isinstance(document.get("provenance"), dict))


def unfinished_report(status: str, error: str) -> str:
    """A report with no counts, so a consumer reading `failure_count` fails."""
    return json.dumps({"report": REPORT_NAME, "status": status, "error": error},
                      indent=2, ensure_ascii=True, allow_nan=False) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("export_root", type=Path)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--export-id", action="append", dest="export_ids")
    parser.add_argument("--compare-typed", action="store_true")
    parser.add_argument("--allow-missing", action="store_true",
                        help="list specified identities with no row under `missing` without failing; "
                             "observing none still fails")
    args = parser.parse_args(argv)
    try:
        return _run(args, parser)
    except (OSError, InvalidOutputError) as exc:
        console(f"error: {exc}", file=sys.stderr)
        return 2


def _run(args, parser):
    if args.output:
        try:
            args.output = output_entry(args.output)
            root = args.export_root.resolve()
            nested = root in args.output.parents
            parts = args.output.relative_to(root).parts if nested else (args.output.name,)
            if args.output.suffix.lower() == ".parquet" or any(part.lower() in EXPORT_FILENAMES for part in parts):
                parser.error("--output must not name an export table or manifest")
            inputs = [args.evidence, Path(__file__)]
            if not nested:  # The explicit input can be a single file with any name.
                inputs.append(root)
            refuse_input_path(args.output, inputs)
        except (ValueError, RuntimeError) as exc:
            parser.error(display_text(exc, sys.stderr))
        if path_lexists(args.output) and not is_own_report(args.output):
            shown = display_text(args.output, sys.stderr)
            parser.error(f"--output {shown} exists and is not a {REPORT_NAME} report; "
                         "refusing to replace it")
        # Before reading any input: a run that raises must leave this behind,
        # never an earlier pass.
        atomic_write_text(args.output, unfinished_report("incomplete", "validation did not finish"))
    try:
        specifications, digest = _load_with_digest(args.evidence)
        report = validate(args.export_root, specifications, args.export_ids, args.compare_typed)
    except Exception as exc:
        if args.output:
            atomic_write_text(args.output, unfinished_report("error", f"{type(exc).__name__}: {exc}"))
        if not isinstance(exc, (InputError, OSError)):
            raise
        console(f"error: {exc}", file=sys.stderr)
        return 2
    failed = bool((report["missing"] and not args.allow_missing) or not report["fields"]
                  or report["failure_count"] or report["typed_mismatch_count"])
    report = {"report": REPORT_NAME, "status": "fail" if failed else "pass", **report}
    report["provenance"] = {
        "export_root": str(args.export_root.resolve()),
        "parquet_files": report.pop("parquet_files"),
        "export_ids": sorted(set(args.export_ids)) if args.export_ids else None,
        "compare_typed": args.compare_typed,
        "allow_missing": args.allow_missing,
        "specification": str(args.evidence.resolve()),
        "specification_sha256": digest,
    }
    rendered = json.dumps(report, indent=2, ensure_ascii=True, allow_nan=False) + "\n"
    if args.output:
        atomic_write_text(args.output, rendered)
    print(rendered, end="")
    if not report["fields"]:
        print("no specified identity was observed", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
