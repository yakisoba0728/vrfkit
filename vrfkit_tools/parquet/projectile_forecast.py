"""Hook trajectory calls are predictions. A warning actor can corroborate each segment."""
from __future__ import annotations

import re
from collections import defaultdict
from typing import NamedTuple

from ..wire import Vector, WireError, check_typed_column, exact_ref, field_scope, parse_array, same_coordinates
from ..wire.decode import decode_exact
from .movement_evidence import Position
from .parameters import scalar, small, transform
from .property_ids import compatible_checksum
from .table_delta import Float32, check_delta

WARNINGS = "Trajectory Warning Segments"
FORECAST = "Multicast Update Segment Data"
SEGMENTS = FORECAST + ".Trajectory Segment Data"
INITIALIZE = "Multicast Initialize Segment"

# The replicated array and the initialization call have distinct parent checksums.
_MEMBERS = (
    ("SegmentLocation_5_", "FVector", 1230477944, 3178899001),
    ("SegmentEndLocation_27_", "FVector", 1160510622, 2723240189),
    ("SegmentForwardVector_6_", "FVector", 1081463839, 1546231785),
    ("SegmentStartDistance_9_", "float", 3992055908, 1646263625),
    ("SegmentEndDistance_11_", "float", 651812150, 582867684),
    ("IsLastSegment_20_", "bool", 545781236, 3958492006),
    ("IsBounce_22_", "bool", 3596329075, 1477280378),
    ("IsTeleport_24_", "bool", 658221329, 3025633174),
)
_TYPES = ("VectorDouble",) * 3 + ("Float",) * 2 + ("Bool",) * 3


class Segment(NamedTuple):
    location: Vector
    end: Vector
    forward: Vector
    start_distance: float
    end_distance: float
    last: bool
    bounce: bool
    teleport: bool


class Forecast(NamedTuple):
    at: Position
    segments: tuple[Segment, ...]
    references: Position | None
    warnings: tuple[Position | None, ...]


def _signature(declared, *, direct):
    parent = 443358081 if direct else 1119986117
    result = []
    for handle, (prefix, kind, nested, flat) in enumerate(_MEMBERS, 0 if direct else 1):
        label, crc = declared.get(handle, ("", None))
        if (crc != (flat if direct else nested) or not re.fullmatch(prefix + r"[A-F0-9]{32}", label)
                or compatible_checksum(label, kind, parent=parent) != crc):
            raise WireError("segment_declaration")
        result.append((INITIALIZE + "." + label, crc))
    return result


def _dense(row, handles):
    delta = parse_array(row["raw_bits"], row["bit_count"], handles, canonical=True)
    size, edits, leaves = delta
    if not size or size != edits or len(leaves) != size * len(handles):
        raise WireError("forecast_size")
    for offset, leaf in enumerate(leaves):
        index, member = divmod(offset, len(handles))
        if leaf.index != index or leaf.handle != handles[member]:
            raise WireError("forecast_index")
    return delta


def _segment(parts):
    # Retain the original bytes for exact confirmation, including signed zero.
    values = (decode_exact(raw, width, kind) for (width, raw), kind in zip(parts, _TYPES, strict=True))
    return Segment(*values), tuple(raw for _, raw in parts)


class Forecasts:
    def __init__(self):
        self.links, self.initial = defaultdict(list), defaultdict(list)
        self.calls = []

    def references(self, at, row, declared):
        if declared.get(17) != (WARNINGS, 726413001):
            raise WireError("warnings_declaration")
        delta = _dense(row, (17,))
        refs = tuple(exact_ref(leaf.payload, leaf.width) for leaf in delta.leaves)
        check_delta(row, delta, lambda leaf: (WARNINGS, refs[leaf.index]), "projection")
        if len(set(refs)) != len(refs) or any(not ref or ref & 1 for ref in refs):
            raise WireError("warning_reference")
        self.links[at.actor, at.time_ms].append((at, refs))

    def forecast(self, at, row, declared):
        check_typed_column(row, "value_str", "projection")
        if row["compatible_checksum"] != 2444458738 or declared.get(0) != ("Trajectory Segment Data", 2444458738):
            raise WireError("forecast_declaration")
        _signature(declared, direct=False)
        delta = _dense(row, range(1, 9))
        leaves = delta.leaves
        segments = tuple(_segment([leaf[2:] for leaf in leaves[i:i + 8]]) for i in range(0, len(leaves), 8))

        def member(leaf):
            value = segments[leaf.index][0][leaf.handle - 1]
            return declared[leaf.handle][0], Float32(value) if leaf.handle in (4, 5) else value

        check_delta(row, delta, member, "projection")
        self.calls.append((at, segments))

    def initialize(self, at, rows, declared):
        if len(rows) != len(_TYPES):
            raise WireError("warning_size")
        parts = []
        for (i, row), expected in zip(rows, _signature(declared, direct=True), strict=True):
            if (i != at.row + len(parts) or not same_coordinates(row, rows[0][1]) or not field_scope(row, None)
                    or (row["field_name"], row["compatible_checksum"]) != expected):
                raise WireError("warning_member")
            kind = _TYPES[len(parts)]
            if kind == "VectorDouble":
                transform(row)
            elif kind == "Float":
                scalar(row, "f")
            else:
                small(row, 1, boolean=True)
            parts.append((row["bit_count"], row["raw_bits"]))
        _, raw = _segment(parts)
        self.initial[at.actor, at.time_ms].append((at, raw))

    def finish(self, actors):
        for at, entries in self.calls:
            link, warnings = None, [None] * len(entries)
            candidates = self.links.get((at.actor, at.time_ms), ())
            if len(candidates) == 1:
                prior, refs = candidates[0]
                if at.follows(prior) and len(refs) == len(entries):
                    link = prior
                    for i, actor in enumerate(refs):
                        calls = self.initial.get((actor, at.time_ms), ())
                        if len(calls) == 1 and actors.at(actor, at.clock()) and calls[0][1] == entries[i][1]:
                            warnings[i] = calls[0][0]
            yield Forecast(at, tuple(segment for segment, _ in entries), link, tuple(warnings))
