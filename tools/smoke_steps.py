"""Recover a signed step coordinate from each observed targeting double.

The step is a widened binary32 value divided by 128. The start and lower
anchors change precision with the build. On later builds, returning across
a power of two can give two distinct doubles at the same step coordinate.
This evidence describes representable values, never a unique button history.
"""
from __future__ import annotations

from functools import lru_cache
import math
import struct

from ability_resources import AIM_BUILDS, TARGETING
from resource_history import ORDER
from smoke_fields import PREFIX
from smoke_geometry import BASES, HZ, STEP
from wire_bits import WireError

WIDE = {PREFIX + b for b in ("13.04", "13.05", "13.06", "13.08", "13.10", "13.11", "china-13.11")}


def _origin(base, wide):
    return base if wide else struct.unpack("<f", struct.pack("<f", base))[0]


@lru_cache(maxsize=2)
def _coordinates(wide):
    # Enumerate the finite set from each anchor, in both directions.
    # A clamp restarts at an anchor. Repeated writes need no extra state.
    lower = _origin(min(BASES), wide)
    points = {_origin(base, wide): (base, 0) for base in BASES}
    pending = list(points)
    while pending:
        value = pending.pop()
        base, n = points[value]
        for delta in (-1, 1):
            new = value + delta * STEP
            if lower <= new <= 1 and new not in points:
                points[new] = base, n+delta
                pending.append(new)
    return points


def coordinate(build, value):
    if build not in AIM_BUILDS:
        raise WireError("smoke_charge_build")
    wide = build in WIDE
    if type(value) is not float or not math.isfinite(value) or value not in _coordinates(wide):
        raise WireError("smoke_charge_step")
    base, n = _coordinates(wide)[value]
    origin = _origin(base, wide)
    return dict(anchor=base, steps=n, anchor_value=origin, widened_anchor=not wide,
                direct_error=value - (origin + n*STEP), other_precision=value in _coordinates(not wide),
                double_step=value == origin + n*(.35/HZ))


def report(build, rows):
    for row in rows:
        if row["field_name"] != TARGETING:
            continue
        value = row["value"]
        try:
            if row["status"] != "decoded":
                raise WireError("smoke_charge_source")
            point = coordinate(build, value)
            if row["bit_count"] != 64 or struct.pack("<d", value).hex() != row["raw_bits_hex"]:
                raise WireError("smoke_charge_bits")
            status = "decoded"
        except WireError as error:
            point, status = None, str(error)
        yield dict(resource_row_ordinal=ORDER(row), checkpoint_index=row["checkpoint_index"],
                   actor_net_guid=row["actor_net_guid"], coordinate=point, status=status)
