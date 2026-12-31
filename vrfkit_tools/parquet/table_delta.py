"""Verify optional table JSON against already parsed RepLayout edits."""
from __future__ import annotations

import json
import struct
from itertools import groupby
from operator import itemgetter

from ..wire import Delta, WireError, check_typed_column


class Float32(float):
    """Compare a projected decimal at the source field's wire precision."""


def edits_value(capacity, cells) -> dict:
    """Reconstruct only the transmitted edits, including resize-only writes."""
    edits = []
    for index, fields in groupby(cells, itemgetter(0)):
        members = [dict(handle=h, name=name, value=value) for _, h, name, value in fields]
        edits.append(dict(index=index, members=members))
    return dict(capacity=capacity, edits=edits)


def delta_value(delta: Delta, member) -> dict:
    result = edits_value(delta.capacity, ((leaf.index, leaf.handle, *member(leaf)) for leaf in delta.leaves))
    if len(result["edits"]) != delta.elements:
        raise ValueError("missing array members")
    return result


def _object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate key")
    return result


def _same(actual, expected):
    if isinstance(expected, float):
        # Rust writes the shortest round-tripping decimal, including -0.
        fmt = "<f" if isinstance(expected, Float32) else "<d"
        return type(actual) in (int, float) and struct.pack(fmt, actual) == struct.pack(fmt, expected)
    if isinstance(expected, (list, tuple)):
        return (type(actual) is list and len(actual) == len(expected)
                and all(_same(a, b) for a, b in zip(actual, expected)))
    if type(actual) is not type(expected):
        return False
    if isinstance(expected, dict):
        return actual.keys() == expected.keys() and all(_same(actual[k], v) for k, v in expected.items())
    return actual == expected


def check_json(row, expected, reason: str) -> None:
    """Keep legacy raw-only rows and reject any disagreeing companion."""
    check_typed_column(row, "value_str", reason)
    text = row.get("value_str")
    if text is None:
        return
    if len(text) > 16 << 20:
        raise WireError(reason)
    try:
        actual = json.loads(text, object_pairs_hook=_object,
                            parse_int=lambda s: -0.0 if s == "-0" else int(s))
        if _same(actual, expected()):
            return
    except (ValueError, RecursionError, OverflowError, struct.error):
        pass
    raise WireError(reason)


def check_delta(row, delta: Delta, member, reason: str) -> None:
    check_json(row, lambda: delta_value(delta, member), reason)


def check_call(row, decoded, reason: str) -> None:
    """Compare the measured envelope after the RPC reader checked its raw body."""
    def companion():
        arguments = [{k: part[k] for k in ("handle", "name", "value")} for part in decoded["parameters"]]
        body = {0: "empty", 9: "omitted"}.get(decoded["body_bit_count"], "parameters")
        return dict(method=decoded["function"], body=body, arguments=arguments)

    check_json(row, companion, reason)
