"""Compare ReplicatedMovement widths with independently sent spawn angles.

Two byte components and one short component both take 19 bits with the
presence flags. Check both decodes on every row. Use only an actor's first
movement, in the same packet as its unique non-origin open, as a witness.
See docs/DATA.md for the Cable NetToss result and remaining limitations.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import sys

import pyarrow as pa

from check_rep_movement_levels import FIELD, LEVELS, MIN_SPAWN, SPAWN_SLACK
from atomic_io import console
from export_scan import discover_exports
from validate_type_evidence import decode_exact, exported_value
from wire_bits import VALUE_COLUMNS, finite_vectors, iter_text_matches, require_u32_keys, same_coordinates

NET_TOSS = "/Game/Characters/Cable/S0/Ability_4/Projectile_NetToss_Underhand.Projectile_NetToss_Underhand_C"
KEY = ["actor_net_guid", "channel_index", "time_ms", "packet_id"]
POINT = ["spawn_x", "spawn_y", "spawn_z"]
VELOCITY = ["spawn_vx", "spawn_vy", "spawn_vz"]
ROTATION = ["spawn_pitch", "spawn_yaw", "spawn_roll"]
WIRE = ["handle", "compatible_checksum", "object_net_guid", "raw_bits", "bit_count", "value_str"]
TYPES = {"byte": ("RepMovementByte", 8), "short": ("RepMovementShort", 16)}


def summary():
    keys = ("exact", "angles", "velocity", *(f"scale_{s}" for s in LEVELS), *(f"typed_{s}" for s in LEVELS))
    return {"rows": 0, "rejected": 0, "joins": 0, "both_exact": 0, "different_angles": 0,
            **{name: Counter(dict.fromkeys(keys, 0)) for name in TYPES}}


def _angles_match(actual, spawn, width):
    # Independent quantization at spawn (16 bits) and on movement (8 or 16).
    tolerance = 180 / (1 << width) + 180 / (1 << 16)
    return finite_vectors(actual, spawn) and all(
        abs((x - y + 180) % 360 - 180) <= tolerance for x, y in zip(actual, spawn))


def _vector_match(actual, spawn, scale):
    return finite_vectors(actual, spawn) and all(
        abs(x - y) <= 0.5 / scale + SPAWN_SLACK for x, y in zip(actual, spawn))


def _score(row, anchor, counts, compare):
    angles = []
    for key, (name, width) in TYPES.items():
        try:
            value = decode_exact(row["raw_bits"], row["bit_count"], name)
        except ValueError:
            continue
        s = counts[key]
        s["exact"] += 1
        angles.append(value["rotation"])
        if anchor:
            point, velocity, rotation = anchor
            s["angles"] += _angles_match(value["rotation"], rotation, width)
            s["velocity"] += _vector_match(value["linear_velocity"], velocity, 1)
        location = value["location"]
        if not location.get("scaled"):
            continue
        shown = exported_value(row, name) if compare else None
        for scale in LEVELS:
            coords = tuple(x / scale for x in location["packed"])
            if anchor:
                s[f"scale_{scale}"] += _vector_match(coords, point, scale)
            if compare:
                s[f"typed_{scale}"] += shown == {**value, "location": coords}
    if len(angles) == 2:
        counts["both_exact"] += 1
        counts["different_angles"] += angles[0] != angles[1]
    elif not angles:
        counts["rejected"] += 1


def inspect(export, group, counts, compare):
    opens = defaultdict(list)
    actors = iter_text_matches(export / "actors.parquet", [*KEY, *POINT, *VELOCITY, *ROTATION],
                               class_path=group, event="open")
    for ordinal, actor in actors:
        require_u32_keys(ordinal, actor, "actors", *KEY)
        key = tuple(actor[k] for k in KEY)
        vectors = tuple(tuple(actor[k] for k in names) for names in (POINT, VELOCITY, ROTATION))
        valid = finite_vectors(*vectors)
        opens[key[:2]].append((key, vectors if valid and math.hypot(*vectors[0]) >= MIN_SPAWN else None))
    fields = iter_text_matches(export / "fields.parquet", [*KEY, *WIRE], optional=VALUE_COLUMNS[:-1],
                               group_path=group, field_name=FIELD)
    for _, row in fields:
        counts["rows"] += 1
        key = tuple(row[k] for k in KEY)
        if not same_coordinates(row, row):
            counts["rejected"] += 1
            continue
        candidates = opens.pop(key[:2], [])
        if (any(row.get(k) is not None for k in VALUE_COLUMNS[:-1])
                or row["object_net_guid"] is not None or row["handle"] != 10
                or row["compatible_checksum"] != 2749104612 or len(candidates) > 1):
            counts["rejected"] += 1
            continue
        anchor = candidates[0][1] if candidates and candidates[0][0] == key else None
        if anchor:
            counts["joins"] += 1
        _score(row, anchor, counts, compare)


def supported(counts):
    """Choose only from wire and independent spawn evidence, never the overlay."""
    if counts["rejected"] or not counts["joins"]:
        return []
    return [(key, scale) for key in TYPES for scale in LEVELS
            if counts[key]["exact"] == counts["rows"]
            and all(counts[key][k] == counts["joins"] for k in ("angles", "velocity", f"scale_{scale}"))]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", type=Path, nargs="+")
    parser.add_argument("--group", default=NET_TOSS, help="full class path, defaults to Cable underhand NetToss")
    parser.add_argument("--compare-typed", action="store_true", help="check the sole supported reading on every row")
    args = parser.parse_args(argv)
    counts = summary()
    try:
        exports = discover_exports(args.roots)
        for export in exports:
            inspect(export, args.group, counts, args.compare_typed)
    except (OSError, ValueError, KeyError, pa.ArrowException) as error:
        console(f"spawn-rotations: {error}", file=sys.stderr)
        return 2
    choices = supported(counts)
    print(json.dumps({"group": args.group, "exports": len(exports), **counts, "supported": choices}, sort_keys=True))
    if not counts["rows"]:
        return 2
    if len(choices) != 1:
        return 1
    name, scale = choices[0]
    return int(args.compare_typed and counts[name][f"typed_{scale}"] != counts["rows"])


if __name__ == "__main__":
    raise SystemExit(main())
