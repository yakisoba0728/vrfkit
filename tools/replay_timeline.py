#!/usr/bin/env python3
"""Build round bookmarks and a time window from a vrfkit export.

All times are replay milliseconds. Ability actors and effect observations
are evidence of replicated state, not inferred casts or hit counts.
"""
from __future__ import annotations

import argparse
from bisect import bisect_right
from collections import defaultdict
from contextlib import ExitStack, closing, contextmanager
from itertools import chain
import math
from operator import itemgetter
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import JsonRows, atomic_write_json, console, protected_tables, refuse_input_path
from export_scan import is_u32, projected_batches
from wire_bits import (column_records, movement_key, require_projection, rows_at,
                       selected_batches, text_mask)

#: Event groups the export emits (crates/vrf-container/src/event.rs); a name
#: not in that list would silently match no row, so none is listed unmeasured.
BOOKMARKS = {"roundStarted", "switchTeams", "characterDeath", "characterUltimateUsed",
             "spikePlanted", "spikeDefused", "spikeExploded"}
MOVEMENT = ["time_ms", "packet_id", "character_net_guid", "pos_x", "pos_y", "pos_z",
            "yaw", "pitch", "movement_state"]


def _bookmarks(export):
    columns = ["time1", "group", "word0", "word1"]
    labels = pa.array(sorted(BOOKMARKS))
    result, base = [], 0
    with closing(projected_batches(export / "events.parquet", columns)) as batches:
        for batch in batches:
            kind = batch["group"].type
            if pa.types.is_dictionary(kind):
                kind = kind.value_type
            # Casting binary payloads to strings could turn them into bookmarks.
            if pa.types.is_string(kind) or pa.types.is_large_string(kind):
                mask = text_mask(batch, "group", pc.is_in, labels)
                result.extend(rows_at(batch, pc.indices_nonzero(mask), base))
            base += len(batch)
    return result


def _check_measurements(hits, indices):
    """Allow missing measurements and check only selected rows in physical order."""
    inspect_rows = False
    for name, values in zip(hits.column_names, hits.columns, strict=True):
        kind = values.type.value_type if pa.types.is_dictionary(values.type) else values.type
        if pa.types.is_floating(kind):
            inspect_rows |= (kind != values.type or kind.bit_width == 16 or
                             pc.all(pc.is_finite(values)).as_py() is False)
        elif not pa.types.is_integer(kind) and values.null_count < len(values):
            raise ValueError(f"expected numeric movement values in {name}")
    if not inspect_rows:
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
            _check_measurements(hits, indices)  # before sorting, while rows are in file order
            yield pa.RecordBatch.from_arrays([*hits.columns, indices], names=[*hits.column_names, "source_index"])


# Bound the sort, each merge input, and the number of live input streams.
_RUN_ROWS = 65536
_RUN_BATCHES = 256
_MERGE_ROWS = 4096
_FAN_IN = 16
_KEYS = ("time_ms", "packet_id", "source_index")
_ORDER = [(key, "ascending") for key in _KEYS]


def _sorted(batches):
    return pa.Table.from_batches(batches).sort_by(_ORDER)


def _write_run(path, schema, batches):
    with path.open("xb") as sink, pa.ipc.new_stream(sink, schema) as writer:
        for batch in batches:
            writer.write_batch(batch)


def _key(batch, index):
    return tuple(batch[name][index].as_py() for name in _KEYS)


@contextmanager
def _open_run(path):
    with path.open("rb") as source, pa.ipc.open_stream(source) as reader:
        yield reader


def _merge(paths):
    """Merge one batch per run. A physical ordinal makes every key unique."""
    with ExitStack() as files:
        readers, heads, ends = {}, {}, {}

        def advance(path):
            batch = next(readers[path], None)
            if batch is None:
                del heads[path], ends[path]
            else:
                heads[path] = batch
                ends[path] = _key(batch, -1)

        for path in paths:
            readers[path] = files.enter_context(_open_run(path))
            advance(path)
        parts, size = [], 0
        while heads:
            # No unseen batch can precede the smallest final key. Emit all
            # prefixes through it together, advancing at least one reader.
            first = min(ends, key=ends.get)
            limit = ends[first]
            for path, head in heads.items():
                if path == first:
                    parts.append(head)
                    size += len(head)
                    continue
                if _key(head, 0) <= limit:
                    keys = [head[name].to_numpy() for name in _KEYS]
                    n = bisect_right(range(len(head)), limit, key=lambda j: tuple(k[j] for k in keys))
                    parts.append(head.slice(0, n))
                    size += n
                    heads[path] = head.slice(n)
            advance(first)
            if heads and size < _MERGE_ROWS:
                continue
            if len(parts) == 1:
                yield parts[0]
            else:
                yield from _sorted(parts).to_batches(max_chunksize=_MERGE_ROWS)
            parts, size = [], 0


def _ordered(source, resources):
    """Keep small windows in Arrow, spill wide windows into private sorted runs."""
    directory = None
    pending = []
    size = total = runs = 0

    def paths(level, start=0):
        return [directory / f"{level}-{i}" for i in range(start, min(start + _FAN_IN, runs))]

    def spill():
        nonlocal directory, runs
        if directory is None:
            directory = Path(resources.enter_context(TemporaryDirectory()))
        ordered = _sorted(pending)
        _write_run(directory / f"0-{runs}", ordered.schema, ordered.to_batches(max_chunksize=_MERGE_ROWS))
        runs += 1
        pending.clear()

    for batch in source:
        if pending and (size + len(batch) > _RUN_ROWS or len(pending) == _RUN_BATCHES):
            spill()
            size = 0
        pending.append(batch)
        size += len(batch)
        total += len(batch)
    if not runs:
        ordered = _sorted(pending)
        return total, lambda: ordered.to_batches(max_chunksize=1024)
    schema = pending[0].schema
    spill()

    # Limit open files even for much larger than match-sized inputs.
    level = 0
    while runs > _FAN_IN:
        merged = 0
        for start in range(0, runs, _FAN_IN):
            inputs = paths(level, start)
            path = directory / f"{level + 1}-{merged}"
            with closing(_merge(inputs)) as batches:
                _write_run(path, schema, batches)
            merged += 1
            for old in inputs:
                old.unlink()
        runs = merged
        level += 1

    # Own the final reader outside the JSON generator. On a failed write
    # Windows needs every handle closed before removing the run directory.
    return total, lambda: resources.enter_context(closing(_merge(paths(level))))


def _movement(export, start, end, pawn, number, resources):
    def records(batch):
        for row in column_records(batch):
            row["round_number"] = number(row["time_ms"])
            yield row

    def materialize(batches):
        return sorted((row for batch in batches for row in records(batch)), key=itemgetter(*_KEYS))

    with closing(_samples(export, start, end, pawn)) as source:
        if resources is None:
            return materialize(source)
        first = next(source, None)
        if first is None:
            return []
        batches = chain((first,), source)
        # A Parquet projection has a fixed schema. _samples checks every
        # selected integer key for nulls before it can enter a run.
        if "packet_id" not in first.column_names or any(
                first[k].null_count or not pa.types.is_integer(first[k].type) for k in _KEYS):
            return materialize(batches)
        del first
        count, ordered = _ordered(batches, resources)

    def chunks():
        for batch in ordered():
            for start in range(0, len(batch), 1024):
                yield list(records(batch.slice(start, 1024)))
        # Surface a cleanup failure while the JSON is still staged. The
        # caller's ExitStack also covers a writer stopped between batches.
        resources.close()

    return JsonRows(count, chunks)


def build(export, start=0, end=None, pawn=None, abilities=False, effects=False):
    return _build(export, start, end, pawn, abilities, effects, resources=None)


def _build(export, start, end, pawn, abilities, effects, *, resources):
    if not is_u32(start) or (end is not None and (type(end) is not int or not start < end <= 1 << 32)):
        raise ValueError("expected a nonempty [from-ms, to-ms) interval")
    if pawn is not None and (not is_u32(pawn) or pawn == 0):
        raise ValueError("expected a nonzero pawn NetGUID")
    # Starts before the window still determine the round of the first sample.
    bookmarks = _bookmarks(export)
    starts = defaultdict(set)
    for index, event in bookmarks:
        for key in ("time1", "word0", "word1"):
            if (key == "time1" or event[key] is not None) and not is_u32(event[key]):
                raise ValueError(f"events row {index} has invalid {key}")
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
                         path=item["class_path"], unresolved=item["unresolved_reasons"],
                         ability_slot=item.get("ability_slot"), actor_category=item.get("actor_category"),
                         ability_name=item.get("ability_name"))
            add(item["opened_time_ms"], "ability_actor_open", "ability_lifecycle", index, **attrs)
            if item["closed_time_ms"] is not None:
                add(item["closed_time_ms"], "ability_actor_close", "ability_lifecycle", index, **attrs)
    coverage = None
    if effects:
        import extract_player_effects
        result = extract_player_effects.build(export)
        coverage = {k: result["totals"][k] for k in ("blind_coverage_counts", "blind_orphan_child_rows")}
        for index, item in enumerate(result["records"]):
            evidence = {key: item[key] for key in ("blind_evidence", "blind_parent_row_ordinal") if key in item}
            add(item["time_ms"], item["kind"], "player_effects", index,
                actor=item["actor_net_guid"], target_identity=item["target_identity"],
                effect=item["effect_container_path"], packet_id=item["packet_id"], **evidence)
    # Stable for ties within each source. Table order is not cross-stream causality.
    rows.sort(key=lambda r: r["time_ms"])
    movement = [] if pawn is None else _movement(export, start, end, pawn, number, resources)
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
        refuse_input_path(args.out, [Path(__file__), *protected_tables(args.export)])
        with ExitStack() as resources:
            result = _build(args.export, args.from_ms, args.to_ms, args.pawn, args.abilities, args.effects,
                            resources=resources)
            atomic_write_json(args.out, result, indent=None, ensure_ascii=True, allow_nan=False)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1
    print(f"wrote {len(result['timeline'])} markers and {len(result['movement'])} movement samples")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
