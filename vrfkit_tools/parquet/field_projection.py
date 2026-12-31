"""Check optional native projections without changing the raw evidence readers."""
from __future__ import annotations

from functools import cache

from ..core.json_io import strict_json_loads
from ..wire import ExactBits, WireError, array_window, check_typed_column, exact_ref, same_number
from ..wire.decode import decode_exact
from . import _catalog
from .subjects import account_bytes


def _equal(actual, expected):
    # JSON booleans and numbers are distinct even when Python considers
    # them equal. Preserve the sign of zero for floating point values.
    if isinstance(expected, (tuple, list)):
        return (isinstance(actual, list) and len(actual) == len(expected)
                and all(_equal(a, e) for a, e in zip(actual, expected)))
    if type(actual) is not type(expected):
        return False
    if isinstance(expected, dict):
        return actual.keys() == expected.keys() and all(_equal(actual[k], v) for k, v in expected.items())
    if isinstance(expected, float):
        return same_number(actual, expected)
    return actual == expected


def check_json(row, expected, reason):
    """A raw-only legacy export is valid. A companion must agree in full."""
    check_typed_column(row, "value_str", reason)
    text = row.get("value_str")
    if text is None:
        return
    if len(text) > 16 * 1024 * 1024:
        raise WireError(reason)
    try:
        actual = strict_json_loads(text, preserve_negative_zero=True, reject_underflow=True, max_depth=64)
    except ValueError:
        raise WireError(reason) from None
    if not _equal(actual, expected):
        raise WireError(reason)


@cache
def _members():
    table = _catalog.load().tables["data/reflection/members.tsv"]
    return {tuple(map(int, row[:4])): row[6] for row in table.records}


_TYPES = {"flag": "Bool", "i32": "Int32", "f32": "Float", "vector": "VectorDouble",
          "triple": "VectorDouble", "text": "FTextTree"}


def _value(kind, raw, width):
    if kind in _TYPES:
        return decode_exact(raw, width, _TYPES[kind])
    if kind in ("ref", "packed"):
        return exact_ref(raw, width)
    if kind == "i64" and width == 64:
        return int.from_bytes(raw, "little", signed=True)
    if kind == f"code{width}":
        return decode_exact(raw, width, "EnumByte")
    if kind == "name":
        bits = ExactBits(raw, width)
        value = dict(index=bits.packed()) if bits.read(1) else dict(text=bits.fstring(), number=bits.i32())
        bits.finish()
        return value
    if kind in ("subject", "unique_subject"):
        account_bytes(raw, width, unique=kind == "unique_subject")
        return {"redacted": True}
    raise WireError("unknown projection member")


def _array(raw, width, declared, root, parent):
    delta, trailer = array_window(raw, width, canonical=True)
    resize = delta.capacity != 0 and not delta.elements
    if trailer != resize or trailer and (width != 24 or declared[parent][1] not in (4177120669, 1657992962)):
        raise WireError("array projection trailer")
    edits = []
    last = (-1, -1)
    for index, handle, size, payload in delta.leaves:
        if (index, handle) <= last:
            raise WireError("array projection order")
        if index != last[0]:
            edits.append(dict(index=index, members=[]))
        last = index, handle
        name, crc = declared[handle]
        kind = _members()[root, declared[parent][1], handle - parent, crc]
        value = (_array(payload, size, declared, root, handle) if kind == "array"
                 else _value(kind, payload, size))
        edits[-1]["members"].append(dict(handle=handle, name=name, value=value))
    if len(edits) != delta.elements:
        raise WireError("empty array edit")
    return dict(capacity=delta.capacity, edits=edits)


def check_array(row, declared, reason, *, root=2, parent=None):
    """Resolve each physical member against the same root and parent as Rust."""
    check_typed_column(row, "value_str", reason)
    if row.get("value_str") is not None:
        try:
            value = _array(row["raw_bits"], row["bit_count"], declared, declared[root][1],
                           root if parent is None else parent)
        except (ValueError, KeyError, TypeError):
            raise WireError(reason) from None
        check_json(row, value, reason)
