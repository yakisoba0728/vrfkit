#!/usr/bin/env python3
"""Minimap projection of world positions, and a check that it fits an export.

The constants are valorant-api.com's `/v1/maps` (`xMultiplier`, `yMultiplier`,
`xScalarToAdd`, `yScalarToAdd`), supplied by the user and keyed by `mapUrl`,
which is the manifest's `level_names_and_times[0].name`. The axes cross:
`pos_y` drives u and `pos_x` drives v (docs/DATA.md, "Minimap projection").
Hidden actors sit in a park slot, filtered on both x and z: a falling player
also reaches z = -50000.

The command prints the share of live movement rows inside [0,1]^2 and the u/v
range, and exits 1 for a map without constants or a share below `MIN_INSIDE`.
Only the range shows a too-small scale, which containment passes.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

import numpy as np
import pyarrow.parquet as pq

from atomic_io import console, load_manifest, strict_json_loads

#: Parked rows: x -50,879..-49,091 and z -49,920..-49,785 (21,301 rows, 4 exports).
PARK_X, PARK_Z, PARK_RADIUS = -50000.0, -49900.0, 2000.0
#: Eleven of twelve maps put 100% of live rows inside, Abyss 99.68% (falls);
#: the uncrossed axes put 0.9% (Haven) and 3.1% (Fracture).
MIN_INSIDE = 0.99


def load_constants(maps_json: Path, map_url: str) -> dict:
    """The map's four constants; KeyError for a map the file lacks or leaves at 0."""
    document = strict_json_loads(maps_json.read_text(encoding="utf-8"))
    entries = document.get("data") if isinstance(document, dict) else document
    if not isinstance(entries, list):
        raise ValueError(f"{maps_json} must contain a list of maps")
    found = None
    for entry in entries:
        if not isinstance(entry, dict):
            raise ValueError(f"{maps_json} contains a non-object map")
        if entry.get("mapUrl") != map_url or not entry.get("xMultiplier") or not entry.get("yMultiplier"):
            continue
        constants = {}
        for key in ("xMultiplier", "yMultiplier", "xScalarToAdd", "yScalarToAdd"):
            raw = entry.get(key)
            try:
                value = float(raw)
            except (TypeError, ValueError, OverflowError) as exc:
                raise ValueError(f"invalid {key} for {map_url}") from exc
            if isinstance(raw, bool) or not math.isfinite(value):
                raise ValueError(f"invalid {key} for {map_url}")
            constants[key] = value
        if constants["xMultiplier"] and constants["yMultiplier"]:
            if found is not None and found != constants:
                raise ValueError(f"conflicting minimap constants for {map_url}")
            found = constants
    if found is None:
        raise KeyError(f"no minimap constants for {map_url} in {maps_json}")
    return found


def project(pos_x, pos_y, constants: dict):
    """(u, v) in minimap units: u from pos_y, v from pos_x."""
    return (pos_y * constants["xMultiplier"] + constants["xScalarToAdd"],
            pos_x * constants["yMultiplier"] + constants["yScalarToAdd"])


def parked(pos_x, pos_z):
    """True where a row sits in the park slot, judged on both x and z."""
    return (abs(pos_x - PARK_X) <= PARK_RADIUS) & (abs(pos_z - PARK_Z) <= PARK_RADIUS)


def scan(movement: Path, constants: dict, batch_rows: int = 1 << 16, *, strict=False):
    """(rows, live rows, live rows inside [0,1]^2, ((u min, u max), (v min, v max)))
    of a movement table, one batch at a time: only three columns of one batch
    are ever float arrays. A NaN (a null position) propagates into the range
    exactly as it would across the whole column. Strict checks reject any
    missing or nonfinite coordinate before the park-slot exclusion."""
    def coordinate(column):
        values = column.to_numpy(zero_copy_only=False)
        if values.dtype.kind not in "fiu" or (strict and not np.all(np.isfinite(values))):
            raise ValueError("expected finite numeric movement coordinates")
        return values.astype(np.float64)

    total = live = inside = 0
    u_bounds = v_bounds = None
    with pq.ParquetFile(movement, pre_buffer=False) as source:
        for batch in source.iter_batches(batch_size=batch_rows, columns=["pos_x", "pos_y", "pos_z"],
                                         use_threads=False):
            x, y, z = (coordinate(batch.column(name)) for name in ("pos_x", "pos_y", "pos_z"))
            keep = ~parked(x, z)
            u, v = project(x[keep], y[keep], constants)
            total += len(x)
            live += int(keep.sum())
            inside += int(((u >= 0) & (u <= 1) & (v >= 0) & (v <= 1)).sum())
            if u.size:
                batch_u, batch_v = (u.min(), u.max()), (v.min(), v.max())
                u_bounds = batch_u if u_bounds is None else (np.minimum(u_bounds[0], batch_u[0]),
                                                             np.maximum(u_bounds[1], batch_u[1]))
                v_bounds = batch_v if v_bounds is None else (np.minimum(v_bounds[0], batch_v[0]),
                                                             np.maximum(v_bounds[1], batch_v[1]))
    return total, live, inside, (u_bounds, v_bounds)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--export", type=Path, required=True, help="directory written by `vrfkit export`")
    ap.add_argument("--maps", type=Path, required=True, help="valorant-api.com /v1/maps JSON")
    args = ap.parse_args(argv)
    try:
        levels = load_manifest(args.export).get("level_names_and_times")
        if (not isinstance(levels, list) or not levels or not isinstance(levels[0], dict)
                or not isinstance(levels[0].get("name"), str) or not levels[0]["name"]):
            raise ValueError("manifest.json must name a map in level_names_and_times[0]")
        map_url = levels[0]["name"]
        constants = load_constants(args.maps, map_url)
        with np.errstate(over="raise"):
            total, live, inside, bounds = scan(args.export / "movement.parquet", constants, strict=True)
    except (OSError, ValueError, TypeError, KeyError, IndexError, FloatingPointError) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1
    share = inside / live if live else None
    console(f"{map_url}: {json.dumps(constants, sort_keys=True)}")
    print(f"  movement rows: {total}, parked: {total - live}, live: {live}")
    percent = "?" if share is None else f"{share:.4%}"
    print(f"  live rows inside [0,1]^2: {inside} ({percent})")
    if live:
        (u_lo, u_hi), (v_lo, v_hi) = bounds
        print(f"  u {u_lo:.3f}..{u_hi:.3f}, v {v_lo:.3f}..{v_hi:.3f}")
    if share is None:
        print("FAILED: no live movement rows", file=sys.stderr)
        return 1
    if share < MIN_INSIDE:
        print(f"FAILED: {percent} of live rows inside, below {MIN_INSIDE:.0%}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
