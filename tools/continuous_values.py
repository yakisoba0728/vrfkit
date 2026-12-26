"""Exact FName, scalar and nested value windows for continuous effect commands."""
from __future__ import annotations

import math
import struct

from atomic_io import strict_json_loads
from inventory_slots import reference
from wire_bits import (ExactBits, WireError, check_effect_pairs, require_vector_double, same_number,
                       valid_window, vector_text_matches)

SERVER = "DedicatedServerWorldSourceID"
PAIR = {"FloatValues": 3, "VectorValues": 7, "ObjectValues": 11}


def _bits(row):
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    if bits.end % 8 and bits.raw[-1] >> (bits.end % 8):
        raise WireError("effect_padding")
    return bits


def _text_value(row, value):
    if row["value_str"] is not None and row["value_str"] != value:
        raise WireError("effect_name_disagreement")
    return value


def name(row, *, numbered=False):
    bits = _bits(row)
    if bits.read(1):
        value = str(bits.packed())
    else:
        count = bits.i32()
        if not 2 <= count <= 256 or bits.remaining() != count * 8 + 32:
            raise WireError("effect_name_length")
        raw = bits.take_bytes(count * 8)
        number = bits.i32()
        if (raw[-1] or not all(32 <= b <= 126 for b in raw[:-1])
                or number < 0 or (number and not numbered)):
            raise WireError("effect_name")
        value = raw[:-1].decode("ascii")
        if number:
            value += f"_{number - 1}"
    bits.finish()
    return _text_value(row, value)


def source(row, indexed):
    # FName index zero and the unnumbered FString are distinct wire forms.
    # This hot path needs no general string allocation.
    if indexed:
        if not valid_window(row["raw_bits"], row["bit_count"], 9) or row["raw_bits"] != b"\1\0":
            raise WireError("effect_source_index")
        return _text_value(row, "0")
    if row["bit_count"] != 297 or name(row) != SERVER:
        raise WireError("effect_source_name")
    return SERVER


def scalar(row, fmt, typed, *, zero_error="effect_scalar_value"):
    size = struct.calcsize(fmt)
    raw = row["raw_bits"]
    if not valid_window(raw, row["bit_count"], size * 8):
        raise WireError("effect_scalar_width")
    value, = struct.unpack(fmt, raw)
    if not math.isfinite(value):
        raise WireError("effect_scalar_value")
    shown = row[typed]
    if shown is not None and type(shown) is not type(value):
        raise WireError("effect_scalar_value")
    if shown is not None and not same_number(shown, value):
        # Some reports distinguish opposite signs of an otherwise equal zero.
        raise WireError(zero_error if shown == value else "effect_scalar_value")
    return value


def small(row, width, typed):
    bits = _bits(row)
    value = bits.read(width)
    bits.finish()
    shown = row[typed]
    expected = bool if typed == "value_bool" else int
    if shown is not None and (type(shown) is not expected or shown != value):
        raise WireError("effect_small_value")
    return value


def vector(raw, width):
    return require_vector_double(raw, width, "effect_vector_width", "effect_vector_value")


def transform(row):
    return checked_vector(row, vector(row["raw_bits"], row["bit_count"]))


def checked_vector(row, xyz):
    text = row["value_str"]
    if text is not None and not vector_text_matches(text, xyz):
        raise WireError("effect_transform_text")
    return xyz


def check_values(text, pairs, reason):
    """Validate the optional JSON projection of an ordered list of wire pairs."""
    if text is None:
        return
    if not isinstance(text, str):
        raise WireError(reason)
    try:
        check_effect_pairs(strict_json_loads(text, preserve_negative_zero=True), pairs)
    except (ValueError, OverflowError, RecursionError, struct.error) as error:
        raise WireError(reason) from error


def _leaf(bits, handle):
    if bits.packed() != handle + 1:
        raise WireError("effect_values_handle")
    width = bits.packed()
    if width > 192:
        raise WireError("effect_values_leaf")
    return bits.take_bytes(width), width


def pairs(kind, raw, width, text, *, head, limit, allow_empty=False):
    """A complete list of (tag index, value) with adjacent tag and value slots."""
    bits = ExactBits(raw, width)
    n = bits.packed()
    if n > limit or (not n and not allow_empty):
        raise WireError("effect_values_size")
    data_pairs = []
    for i in range(n):
        if bits.packed() != i + 1:
            raise WireError("effect_values_index")
        tag = reference(*_leaf(bits, head))
        data, size = _leaf(bits, head + 1)
        if kind == "ObjectValues":
            value = reference(data, size)
        elif kind == "VectorValues":
            value = vector(data, size)
        else:
            if size != 32:
                raise WireError("effect_values_float_width")
            value, = struct.unpack("<f", data)
            if not math.isfinite(value):
                raise WireError("effect_values_float")
        if bits.packed():
            raise WireError("effect_values_extra_member")
        data_pairs.append((tag, value))
    if bits.packed():
        raise WireError("effect_values_extra_item")
    bits.finish()
    check_values(text, data_pairs, "effect_values_text")
    return data_pairs


def values(tags, kind, client, raw, width, text):
    """The gun's leading manager parameter shifts even the nested handles."""
    result = {}
    for tag, value in pairs(kind, raw, width, text, head=PAIR[kind] + int(client), limit=8):
        key, crc = tags.get(tag, ("", None))
        ammo = kind == "FloatValues" and key == "FiringState.AmmoRemaining"
        if crc != 0 or not (ammo or key == "FXC" or key.startswith("FXC.")) or key in result:
            raise WireError("effect_values_tag")
        result[key] = value
    return result
