#!/usr/bin/env python3
"""Build round bookmarks and a time window from a vrfkit export.

All times are replay milliseconds. Ability actors and effect observations
are evidence of replicated state, not inferred casts or hit counts.
"""
from __future__ import annotations

import argparse
from bisect import bisect_right
from collections import defaultdict
import math
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import atomic_write_json, console, export_inputs, refuse_input_path
from wire_bits import iter_selected, read_parquet

#: Event groups the export emits (crates/vrf-container/src/event.rs); a name
#: not in that list would silently match no row, so none is listed unmeasured.
BOOKMARKS = {"roundStarted", "switchTeams", "characterDeath", "characterUltimateUsed",
             "spikePlanted", "spikeDefused", "spikeExploded"}
MOVEMENT = ["time_ms", "packet_id", "character_net_guid", "pos_x", "pos_y", "pos_z",
            "yaw", "pitch", "movement_state"]


def build(export, start=0, end=None, pawn=None, abilities=False, effects=False):
    if start < 0 or (end is not None and end <= start):
        raise ValueError("expected a nonempty [from-ms, to-ms) interval")
    if pawn is not None and not 0 < pawn <= 0xFFFFFFFF:
        raise ValueError("expected a nonzero pawn NetGUID")
    events = read_parquet(export / "events.parquet",
                          columns=["time1", "group", "word0", "word1"]).to_pylist()
    starts = defaultdict(set)
    for event in events:
        if event["group"] == "roundStarted":
            starts[event["time1"]].add(event["word0"])
    rounds = sorted(starts)

    def number(t):
        i = bisect_right(rounds, t)
        if not i:
            return None
        values = starts[rounds[i - 1]]
        return next(iter(values)) if len(values) == 1 else None

    rows = []

    def add(t, kind, table, index, **attributes):
        if start <= t and (end is None or t < end):
            rows.append(dict(time_ms=t, round_number=number(t), kind=kind, source=table,
                             source_index=index, **attributes))

    for index, event in enumerate(events):
        if event["group"] in BOOKMARKS:
            add(event["time1"], event["group"], "events", index,
                word0=event["word0"], word1=event["word1"])
    if abilities:
        import extract_ability_lifecycle
        for index, item in enumerate(extract_ability_lifecycle.build(export)["records"]):
            attrs = dict(actor=item["actor_net_guid"], player=item["linked_player_net_guid"],
                         path=item["class_path"], unresolved=item["unresolved_reasons"])
            add(item["opened_time_ms"], "ability_actor_open", "ability_lifecycle", index, **attrs)
            if item["closed_time_ms"] is not None:
                add(item["closed_time_ms"], "ability_actor_close", "ability_lifecycle", index, **attrs)
    coverage = None
    if effects:
        import extract_player_effects
        result = extract_player_effects.build(export)
        coverage = {k: result["totals"][k] for k in ("blind_coverage_counts", "blind_orphan_child_rows")}
        for index, item in enumerate(result["records"]):
            add(item["time_ms"], item["kind"], "player_effects", index,
                actor=item["actor_net_guid"], target_identity=item["target_identity"],
                effect=item["effect_container_path"], packet_id=item["packet_id"])
    # Stable for ties within each source. Table order is not cross-stream causality.
    rows.sort(key=lambda r: r["time_ms"])
    movement = []
    if pawn is not None:
        def selected(batch):
            times = batch["time_ms"]
            keep = pc.and_(pc.equal(batch["character_net_guid"], pawn), pc.greater_equal(times, start))
            return keep if end is None else pc.and_(keep, pc.less(times, end))

        # Row groups whose time_ms range misses the window are never read.
        for ordinal, row in iter_selected(export / "movement.parquet", MOVEMENT, selected,
                                          window=("time_ms", start, end)):
            for name, value in row.items():
                if isinstance(value, float) and not math.isfinite(value):
                    raise ValueError(f"movement row {ordinal} has nonfinite {name}")
            movement.append(dict(row, source_index=ordinal, round_number=number(row["time_ms"])))
        movement.sort(key=lambda r: (r["time_ms"], r["packet_id"], r["source_index"]))
    return dict(schema_version=1, from_ms=start, to_ms=end, pawn=pawn,
                abilities=abilities, effects=effects, effect_coverage=coverage,
                timeline=rows, movement=movement)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--from-ms", type=int, default=0)
    parser.add_argument("--to-ms", type=int)
    parser.add_argument("--pawn", type=int, help="include positions for this character NetGUID")
    parser.add_argument("--abilities", action="store_true")
    parser.add_argument("--effects", action="store_true")
    args = parser.parse_args(argv)
    try:
        refuse_input_path(args.out, [Path(__file__), *export_inputs(args.export)])
        result = build(args.export, args.from_ms, args.to_ms, args.pawn, args.abilities, args.effects)
        atomic_write_json(args.out, result, indent=None, ensure_ascii=True, allow_nan=False)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1
    print(f"wrote {len(result['timeline'])} markers and {len(result['movement'])} movement samples")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
