#!/usr/bin/env python3
"""Build round bookmarks and a time window from a vrfkit export.

All times are replay milliseconds. Ability actors and effect observations
are evidence of replicated state, not inferred casts or hit counts.
"""
from __future__ import annotations

import argparse
from bisect import bisect_right
from collections import defaultdict
from contextlib import closing
import math
from operator import itemgetter
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import (JsonRows, atomic_write_json, console, export_inputs, protected_tables,
                       refuse_input_path)
from wire_bits import (column_records, movement_key, read_parquet, require_projection, rows_at,
                       selected_batches, text_mask)

#: Event groups the export emits (crates/vrf-container/src/event.rs); a name
#: not in that list would silently match no row, so none is listed unmeasured.
BOOKMARKS = {"roundStarted", "switchTeams", "characterDeath", "characterUltimateUsed",
             "spikePlanted", "spikeDefused", "spikeExploded"}
MOVEMENT = ["time_ms", "packet_id", "character_net_guid", "pos_x", "pos_y", "pos_z",
            "yaw", "pitch", "movement_state"]


def _bookmarks(export):
    events = read_parquet(export / "events.parquet", columns=["time1", "group", "word0", "word1"])
    kind = events["group"].type
    if pa.types.is_dictionary(kind):
        kind = kind.value_type
    if not (pa.types.is_string(kind) or pa.types.is_large_string(kind)):
        # Casting binary payloads to strings could turn them into bookmarks.
        return [(i, e) for i, e in enumerate(column_records(events)) if e["group"] in BOOKMARKS]
    mask = text_mask(events, "group", pc.is_in, pa.array(sorted(BOOKMARKS)))
    return list(rows_at(events, pc.indices_nonzero(mask), 0))


def _reject_nonfinite(hits, indices):
    """Name the first selected physical row, and its first column, that is not finite."""
    if not any(pa.types.is_dictionary(c.type) or (pa.types.is_floating(c.type) and
               (c.type.bit_width == 16 or pc.all(pc.is_finite(c)).as_py() is False))
               for c in hits.columns):
        return
    for index, row in zip(indices.to_numpy().tolist(), column_records(hits), strict=True):
        for name, value in row.items():
            if isinstance(value, float) and not math.isfinite(value):
                raise ValueError(f"movement row {index} has nonfinite {name}")


def _samples(export, start, end, pawn):
    def selected(batch):
        same = pc.equal(batch["character_net_guid"], pawn)
        movement_key(batch, "character_net_guid")
        times = movement_key(batch, "time_ms")
        keep = pc.and_(same, pc.greater_equal(times, start))
        return keep if end is None else pc.and_(keep, pc.less(times, end))

    with pq.ParquetFile(export / "movement.parquet", pre_buffer=False) as reader:
        require_projection(reader, ("character_net_guid",))
        for base, batch, mask in selected_batches(reader, MOVEMENT, selected, window=("time_ms", start, end)):
            positions = pc.indices_nonzero(mask)
            if not len(positions):
                continue
            hits = batch if len(positions) == batch.num_rows else batch.take(positions)
            if "packet_id" in hits.column_names:
                movement_key(hits, "packet_id")
            indices = pc.add(positions, pa.scalar(base, type=positions.type))
            _reject_nonfinite(hits, indices)  # before sorting, while rows are in file order
            yield pa.RecordBatch.from_arrays([*hits.columns, indices], names=[*hits.column_names, "source_index"])


def _movement(export, start, end, pawn, number, stream):
    def records(batch):
        for row in column_records(batch):
            row["round_number"] = number(row["time_ms"])
            yield row

    keys = ("time_ms", "packet_id", "source_index")

    def materialize(batches):
        return sorted((row for batch in batches for row in records(batch)), key=itemgetter(*keys))

    with closing(_samples(export, start, end, pawn)) as source:
        if not stream:
            return materialize(source)
        batches = list(source)
    if not batches:
        return []
    table = pa.Table.from_batches(batches)
    # Retain Python's ordering and errors for nonstandard or nullable keys.
    if "packet_id" not in table.column_names or any(
            table[k].null_count or not pa.types.is_integer(table[k].type) for k in keys):
        return materialize(batches)
    ordered = table.sort_by([(k, "ascending") for k in keys])
    return JsonRows(len(ordered), lambda: (list(records(b)) for b in ordered.to_batches(max_chunksize=1024)))


def build(export, start=0, end=None, pawn=None, abilities=False, effects=False):
    return _build(export, start, end, pawn, abilities, effects, stream=False)


def _build(export, start, end, pawn, abilities, effects, *, stream):
    if start < 0 or (end is not None and end <= start):
        raise ValueError("expected a nonempty [from-ms, to-ms) interval")
    if pawn is not None and not 0 < pawn <= 0xFFFFFFFF:
        raise ValueError("expected a nonzero pawn NetGUID")
    # Starts before the window still determine the round of the first sample.
    bookmarks = _bookmarks(export)
    starts = defaultdict(set)
    for _, event in bookmarks:
        if event["group"] == "roundStarted":
            starts[event["time1"]].add(event["word0"])
    rounds = sorted(starts)
    numbers = [next(iter(starts[t])) if len(starts[t]) == 1 else None for t in rounds]

    def number(t):
        i = bisect_right(rounds, t)
        return numbers[i - 1] if i else None

    rows = []

    def add(t, kind, table, index, **attributes):
        if start <= t and (end is None or t < end):
            rows.append(dict(time_ms=t, round_number=number(t), kind=kind, source=table,
                             source_index=index, **attributes))

    for index, event in bookmarks:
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
    movement = [] if pawn is None else _movement(export, start, end, pawn, number, stream)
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
        # export_inputs covers tables this export lacks; protected_tables the derived ones.
        refuse_input_path(args.out, [Path(__file__), *export_inputs(args.export),
                                     *protected_tables(args.export)])
        result = _build(args.export, args.from_ms, args.to_ms, args.pawn, args.abilities, args.effects, stream=True)
        atomic_write_json(args.out, result, indent=None, ensure_ascii=True, allow_nan=False)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1
    print(f"wrote {len(result['timeline'])} markers and {len(result['movement'])} movement samples")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
