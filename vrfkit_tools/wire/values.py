"""Independent typed projections and their raw witnesses."""
from __future__ import annotations

import math
import re
import struct
from collections.abc import Mapping
from typing import Any

from .bits import MAX_ELEMENTS, InputError, WireError, exact_ref, is_u32, valid_window

Row = Mapping[str, Any]
Vector = tuple[float, float, float]
VALUE_TYPES = {"value_i64": int, "value_f64": float, "value_bool": bool, "value_str": str}
VALUE_COLUMNS = tuple(VALUE_TYPES)
_SCALAR_COLUMNS = {"bool": "value_bool", "float": "value_f64"}
_PROJECTION_ERROR = {name: f"invalid projection for {name}" for name in VALUE_COLUMNS}
ACTOR_COORDINATES = ("time_ms", "packet_id", "channel_index", "actor_net_guid")
OBJECT_COORDINATES = (*ACTOR_COORDINATES, "object_net_guid")
GROUP_COORDINATES = (*OBJECT_COORDINATES, "group_path")
COORDINATE_COLUMNS = (*GROUP_COORDINATES, "handle")
FIELD_IDENTITY = (*GROUP_COORDINATES, "field_name", "handle", "compatible_checksum", "bit_count")
RAW_FIELDS = (*COORDINATE_COLUMNS, "field_name", "compatible_checksum", "bit_count", "raw_bits")
FIELDS = (*RAW_FIELDS, *VALUE_COLUMNS)
PROPERTY_COLUMNS = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path",
                    "field_name", "bit_count", "raw_bits", *VALUE_COLUMNS)
CP_FIELDS = ("checkpoint_index", "checkpoint_id", *FIELDS)
PROPERTY_SUFFIX = re.compile(r"_\d+_[0-9A-F]{32}$")
_BOUNDS = {"ref": (0, 2**32), "enum": (0, 256), "int": (-(2**31), 2**31),
           "i64": (-(2**63), 2**63)}
_FORMATS = {("float", 32): "<f", ("float", 64): "<d", ("int", 32): "<i", ("i64", 64): "<q"}


def require_u32_keys(ordinal: int, row: Row, source: str, *keys: str) -> None:
    for key in keys:
        value = row.get(key)
        if type(value) is not int or not 0 <= value < 2**32:
            raise InputError(f"{source} row {ordinal} has invalid {key}")


def require_field_keys(ordinal: int, row: Row, *, optional_clocks: bool = False) -> None:
    for key in ("time_ms", "packet_id", "actor_net_guid", "object_net_guid"):
        value = row.get(key)
        if value is None and (key == "object_net_guid" or
                              (optional_clocks and key in ("time_ms", "packet_id"))):
            continue
        if type(value) is not int or not 0 <= value < 2**32:
            raise InputError(f"fields row {ordinal} has invalid {key}")
    if row.get("object_net_guid") and row["object_net_guid"] == row["actor_net_guid"]:
        raise InputError(f"fields row {ordinal} has invalid object_net_guid")


def same_coordinates(row: Row, first: Row, *, same_handle: bool = True) -> bool:
    try:
        time, packet = row["time_ms"], row["packet_id"]
        actor, obj = row["actor_net_guid"], row.get("object_net_guid")
        handle, channel = row["handle"], row["channel_index"]
        group, crc = row["group_path"], row.get("compatible_checksum")
        if row is not first and (
            time != first["time_ms"] or packet != first["packet_id"]
            or actor != first["actor_net_guid"] or obj != first.get("object_net_guid")
            or channel != first["channel_index"] or group != first["group_path"]
            or same_handle and handle != first["handle"]
        ):
            return False
    except KeyError:
        return False
    return (type(time) is int and 0 <= time < 2**32 and type(packet) is int and 0 <= packet < 2**32
            and type(actor) is int and 0 <= actor < 2**32
            and (obj is None or is_u32(obj) and (not obj or obj != actor))
            and type(handle) is int and 0 <= handle < 2**32 and type(channel) is int and 0 <= channel < 2**32
            and isinstance(group, str) and (crc is None or is_u32(crc)))


def field_scope(row: Row, scope: int | None) -> bool:
    key, label = row.get("checkpoint_index"), row.get("checkpoint_id")
    if scope is None:
        return key is None and label is None
    return is_u32(key) and key == scope and isinstance(label, str) and bool(label)


def same_array_source(row: Row, parent: Row) -> bool:
    return (same_coordinates(row, parent, same_handle=False)
            and field_scope(row, parent.get("checkpoint_index"))
            and row.get("checkpoint_id") == parent.get("checkpoint_id"))


def valid_array_index(index: str) -> bool:
    return (0 < len(index) <= 4 and index.isascii() and index.isdecimal()
            and str(int(index)) == index and int(index) < MAX_ELEMENTS)


def indexed_member(name: str, root: str) -> tuple[int, str]:
    prefix = root + "["
    index, _, leaf = name.removeprefix(prefix).partition("].")
    if not name.startswith(prefix) or not leaf or not valid_array_index(index):
        raise InputError(f"invalid {root} index or member")
    return int(index), leaf


def raw_hex(raw: bytes | None) -> str | None:
    if raw is None:
        return None
    if not isinstance(raw, (bytes, bytearray, memoryview)):
        raise InputError("expected a binary payload")
    return raw.hex()


def empty_payload(row: Row) -> bool:
    return type(row.get("bit_count")) is int and not row["bit_count"] and row.get("raw_bits") is None


def check_typed_column(row: Row, column: str | None, reason: str, *, expected: Any = None) -> None:
    integer, number = row.get("value_i64"), row.get("value_f64")
    flag, text = row.get("value_bool"), row.get("value_str")
    if (integer is not None and (column != "value_i64" or type(integer) is not int)
            or number is not None and (column != "value_f64" or type(number) is not float)
            or flag is not None and (column != "value_bool" or type(flag) is not bool)
            or text is not None and (column != "value_str" or type(text) is not str)):
        raise WireError(reason)
    if expected is not None and column in VALUE_TYPES:
        value = row.get(column)
        if value is not None and expected != value:
            raise WireError(reason)


def has_other_typed(row: Row) -> bool:
    return (row.get("other_typed", False) is not False or row.get("value_f64") is not None
            or row.get("value_bool") is not None or row.get("value_str") is not None)


def same_number(left: float, right: float) -> bool:
    return left == right and (left != 0 or math.copysign(1, left) == math.copysign(1, right))


def _read_value(kind: str, raw: bytes, width: int, double: bool) -> float | int | bool | None:
    if valid_window(raw, width):
        if kind == "ref":
            try:
                return exact_ref(raw, width)
            except InputError:
                return None
        if kind == "enum" and 1 <= width <= 8:
            return raw[0] % (1 << width)
        if kind == "bool" and width == 1:
            return bool(raw[0] & 1)
        if layout := _FORMATS.get((kind, width)):
            if kind != "float" or width == 32 or double:
                return struct.unpack(layout, raw)[0]
    return None


def optional_scalar(row: Row, kind: str, *, allow_double: bool = False) -> tuple[Any, bool]:
    """Return the value and whether the only witness was the raw window."""
    column = _SCALAR_COLUMNS.get(kind, "value_i64")
    check_typed_column(row, column, _PROJECTION_ERROR[column])
    value = row.get(column)
    if value is not None and kind in _BOUNDS:
        low, high = _BOUNDS[kind]
        if not low <= value < high:
            raise InputError(f"{column} outside the {kind} range")
    if row.get("raw_bits") is None:
        return value, False
    raw = _read_value(kind, row["raw_bits"], row.get("bit_count"), allow_double)
    if value is None:
        return raw, raw is not None
    if raw is None or (not same_number(value, raw)
                       and not (kind == "float" and math.isnan(value) and math.isnan(raw))):
        raise InputError(f"{column} disagrees with the raw {kind} window")
    return value, False


def remember_component(owners: dict[int, int], row: Row) -> None:
    component = row["object_net_guid"]
    if component and owners.setdefault(component, row["actor_net_guid"]) != row["actor_net_guid"]:
        raise InputError("component belongs to multiple actors")


def owner_reference(row: Row) -> int | None:
    owner, _ = optional_scalar(row, "ref")
    if owner and owner == row["actor_net_guid"]:
        raise InputError("Owner cannot be the actor itself")
    return row.get("value_i64")


def finite_measurements(values, *, size: int | None = None) -> bool:
    if size is not None and (not isinstance(values, (list, tuple)) or len(values) != size):
        return False
    return all(type(v) in (int, float) and math.isfinite(v) for v in values)


def finite_vectors(*vectors) -> bool:
    return all(finite_measurements(v, size=3) for v in vectors)


def vector_text(text: str | None) -> Vector | None:
    if not isinstance(text, str) or text[:1] != "(" or text[-1:] != ")":
        return None
    try:
        x, y, z = (float(v) for v in text[1:-1].split(","))
        return x, y, z
    except ValueError:
        return None


def finite_vector_text(text: str | None) -> Vector | None:
    point = vector_text(text)
    return point if finite_vectors(point) else None


def vector_text_matches(text: str, xyz: Vector) -> bool:
    shown = vector_text(text)
    return shown is not None and struct.pack("<3d", *shown) == struct.pack("<3d", *xyz)


def vector_double(text: str | None, raw: bytes | None, bit_count: int) -> tuple[Vector | None, str]:
    shown = vector_text(text)
    wire = struct.unpack("<3d", raw) if valid_window(raw, bit_count, 192) else None
    if any(point and not finite_vectors(point) for point in (shown, wire)):
        return None, "nonfinite"
    if text is not None and raw is not None:
        if wire is None or shown is None or struct.pack("<3d", *shown) != raw:
            return None, "disagree"
    if shown is not None:
        return shown, "typed"
    return (wire, "raw") if wire else (None, "missing")


def require_vector_double(raw: bytes, bit_count: int, width_error: str, value_error: str) -> Vector:
    value, why = vector_double(None, raw, bit_count)
    if value is None:
        raise WireError(value_error if why == "nonfinite" else width_error)
    return value


def check_effect_pairs(typed, pairs) -> None:
    if type(typed) is not list or len(typed) != len(pairs):
        raise InputError("effect array length")
    for item, (tag, expected) in zip(typed, pairs, strict=True):
        if (type(item) is not dict or set(item) != {"value", "tag"}
                or type(item["tag"]) is not int or item["tag"] != tag):
            raise InputError("effect tag")
        value = item["value"]
        if isinstance(expected, tuple):
            valid = (type(value) is dict and set(value) == set("xyz")
                     and all(type(value[k]) in (int, float) and same_number(value[k], v)
                             for k, v in zip("xyz", expected, strict=True)))
        elif type(expected) is float:
            valid = type(value) in (float, int) and struct.pack("<f", value) == struct.pack("<f", expected)
        else:
            valid = type(value) is int and value == expected
        if not valid:
            raise InputError("effect value")
