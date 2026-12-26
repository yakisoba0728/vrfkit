"""Compare connection arrays, team membership and AFK evidence in one checkpoint export.

The report contains counts only. It reads both populations, including
their declarations, and verifies expanded rows against the original bits.
A disagreement between independent observations contributes to the counts.
A missing witness or malformed source aborts the report.
"""
from __future__ import annotations

import argparse
from collections import defaultdict
from contextlib import closing
from itertools import groupby
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import strict_json_loads
import connection_events
from connection_history import History, counters
from connection_scope import ARRAY, GROUPS, MEMBERS, Scope, roster, routes
from movement_evidence import Actors
from replication_schema import read_declarations
import team_state
from wire_bits import (WireError, checkpoint_labels, column_records, iter_selected, load_net_guids,
                       read_parquet, remember_checkpoint, require_projection, require_text_columns,
                       rows_at, text_mask)

PROBE = ["group_path", "field_name", "compatible_checksum", "handle"]
COORDS = ["actor_net_guid", "channel_index", "time_ms", "packet_id"]
COLUMNS = [*PROBE, *COORDS, "object_net_guid", "raw_bits", "bit_count",
           "value_i64", "value_bool", "value_str", "value_f64"]
EVENTS = ["group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
          "payload_seconds", "raw_payload"]
REFERENCES = {"Owner", "UniqueId", "Subject", "SpawnedCharacter"}


def _rows(export, build, saved):
    """Select candidates by name, checksum or scoped parent handle."""
    path = export / ("checkpoint_fields.parquet" if saved else "fields.parquet")
    columns = COLUMNS + (["checkpoint_index", "checkpoint_id"] if saved else [])
    handles = routes(build)
    groups = pa.array(GROUPS)
    references = pa.array(sorted(REFERENCES))

    def mask(batch):
        require_text_columns(batch.schema, "group_path", "field_name")
        parent = text_mask(batch, "field_name", pc.starts_with, ARRAY)
        use = pc.fill_null(parent, False)
        use = pc.or_kleene(use, pc.equal(batch.column("compatible_checksum"), MEMBERS[0][1]))
        for path, handle in handles.items():
            group = text_mask(batch, "group_path", pc.equal, path)
            use = pc.or_kleene(use, pc.and_kleene(group, pc.equal(batch.column("handle"), handle)))
        if not saved:
            team = text_mask(batch, "group_path", pc.equal, team_state.TEAM)
            use = pc.or_kleene(use, team)
        refs = pc.and_(text_mask(batch, "group_path", pc.is_in, groups),
                       text_mask(batch, "field_name", pc.is_in, references))
        return pc.or_kleene(use, refs)

    # Team and identity updates are sparse. Every snapshot repeats the roster.
    return iter_selected(path, columns, mask, probe_columns=None if saved else PROBE, require_columns=True)


def _actors(export, saved, labels=None):
    path = export / ("checkpoint_actors.parquet" if saved else "actors.parquet")
    columns = [*COORDS, "class_path", "event"] + (["checkpoint_index"] if saved else [])
    with pq.ParquetFile(path, pre_buffer=False) as source:
        require_projection(source, columns)
        require_text_columns(source.schema_arrow, "class_path", "event")
        if saved:
            columns.append("checkpoint_id")
        table = source.read(columns=columns, use_threads=False)
    if saved:
        checkpoint_labels(table, {} if labels is None else labels)
    # Restrict materialization to actors with a relevant open. Include
    # their closes and any conflicting opens, regardless of class.
    selected = table.filter(pc.is_in(table["class_path"], pa.array(GROUPS)))
    positions = pc.indices_nonzero(pc.is_in(table["actor_net_guid"], pc.unique(selected["actor_net_guid"])))
    buckets = defaultdict(Actors)
    for ordinal, row in rows_at(table, positions, 0):
        buckets[row.get("checkpoint_index")].add(ordinal, row)
    return dict(buckets)


def _teams(export, scope, rows):
    registry = load_net_guids(export, "path", "outer_net_guid")
    reader = team_state.Decoder(scope.build, scope.declared, registry, scope.actors)
    teams = {}
    for _, field in rows:
        if field["group_path"] == team_state.TEAM:
            actor = field["actor_net_guid"]
            value = reader.decode(field)
            if actor in teams and teams[actor] != value:
                raise WireError("connection_team_change")
            teams[actor] = value
    if teams.keys() != scope.players.keys():
        raise WireError("connection_teams")
    return teams


def main_history(export, build, players, declared):
    """Fold only the original main stream. Checkpoint reads happen separately."""
    main = list(_rows(export, build, False))
    actors = _actors(export, False)
    if None not in actors:
        raise WireError("connection_main")
    scope = Scope(build, None, declared, actors[None], players, (r for _, r in main))
    history = History(_teams(export, scope, main))
    counts = history.read(scope, main)
    return scope, history, counts


def check(export):
    manifest = strict_json_loads((export / "manifest.json").read_bytes())
    build, players = manifest["replay_build"], roster(manifest["players"])
    labels = {}
    declared = read_declarations(export, manifest, (*GROUPS, team_state.TEAM), labels=labels)
    scope, history, counts = main_history(export, build, players, declared)
    events = read_parquet(export / "events.parquet", columns=EVENTS)
    evidence = connection_events.summarize(list(column_records(events)), tuple(players), history.first_full_ms,
                                           scope.clears, history.flags)
    del events
    saved = counters(True)
    seen = set()
    actors = _actors(export, True, labels)
    with closing(_rows(export, build, True)) as source:
        for index, records in groupby(source, key=lambda pair: pair[1]["checkpoint_index"]):
            if index is None or index in seen or index not in actors:
                raise WireError("connection_checkpoint")
            seen.add(index)
            rows = list(records)
            if not all(remember_checkpoint(labels, row) for _, row in rows):
                raise WireError("connection_checkpoint")
            snapshot = Scope(build, index, declared, actors[index], players, (r for _, r in rows))
            saved.update(history.read(snapshot, rows))
    if seen != actors.keys() or seen != declared.keys() - {None}:
        raise WireError("connection_missing_checkpoint")
    return {"fields": counts, "checkpoint_fields": saved, "events": evidence}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        report = check(args.export_dir)
    except (OSError, ValueError, TypeError, KeyError, OverflowError, pa.ArrowException):
        # Paths, values and exception messages may all contain private data.
        print("Could not verify the connection arrays or their independent evidence.", file=sys.stderr)
        return 1
    print(json.dumps(report, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
