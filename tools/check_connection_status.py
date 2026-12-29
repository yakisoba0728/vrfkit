"""Compare connection arrays, team membership and AFK evidence in one checkpoint export.

The report contains counts only. It reads both populations, including
their declarations, and verifies expanded rows against the original bits.
A disagreement between independent observations contributes to the counts.
A missing witness or malformed source aborts the report.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing
from itertools import groupby

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, run_export_check
import connection_events
from connection_history import History, counters
from connection_scope import ARRAY, GROUPS, MEMBERS, Scope, roster, routes
from extract_kill_ledger import read_candidates
from movement_evidence import Actors
from replication_schema import read_declarations
import team_state
from wire_bits import (FIELD_LABELS, InputError, WireError, checkpoint_labels, iter_selected, load_net_guids,
                       projected_file, remember_checkpoint, rows_at, text_mask)

ACTOR_BATCH_ROWS = 16_384
PROBE = ["group_path", "field_name", "compatible_checksum", "handle"]
COORDS = ["actor_net_guid", "channel_index", "time_ms", "packet_id"]
COLUMNS = [*PROBE, *COORDS, "object_net_guid", "raw_bits", "bit_count",
           "value_i64", "value_bool", "value_str", "value_f64"]
REFERENCES = {"Owner", "UniqueId", "Subject", "SpawnedCharacter"}


def _rows(export, build, saved):
    """Select candidates by name, checksum or scoped parent handle."""
    path = export / ("checkpoint_fields.parquet" if saved else "fields.parquet")
    columns = COLUMNS + (["checkpoint_index", "checkpoint_id"] if saved else [])
    handles = routes(build)
    groups = pa.array(GROUPS)
    references = pa.array(sorted(REFERENCES))

    def mask(batch):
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
    return iter_selected(path, columns, mask, probe_columns=None if saved else PROBE,
                         require_columns=True, text_columns=FIELD_LABELS)


def _actor_rows(source, columns, labels):
    """Select opens and all earlier and later activity of the same GUID."""
    paths = pa.array(GROUPS)
    schema = source.schema_arrow
    guid = "actor_net_guid"

    def relevant(batch):
        return pc.filter(batch[guid], pc.is_in(batch["class_path"], paths))

    # Legacy checkpoint coordinates need the full-column type, range and
    # null checks in that order before any checkpoint label is examined.
    if (source.metadata.num_rows <= ACTOR_BATCH_ROWS or schema.field(guid).type != pa.uint32()
            or (labels is not None and (schema.field("checkpoint_index").nullable
                                        or schema.field("checkpoint_index").type != pa.uint32()))):
        table = source.read(columns=columns, use_threads=False)
        if labels is not None:
            checkpoint_labels(table, labels)
        positions = pc.indices_nonzero(pc.is_in(table[guid], pc.unique(relevant(table))))
        yield from rows_at(table, positions, 0)
        return

    # Discover actors across all snapshots. A later matching open also
    # selects earlier closes and conflicting opens, regardless of class.
    wanted = set()
    for batch in source.iter_batches(columns=[guid, "class_path"], batch_size=ACTOR_BATCH_ROWS, use_threads=False):
        wanted.update(pc.unique(relevant(batch)).to_pylist())
    targets = pa.array(list(wanted), type=pa.uint32())
    del wanted

    # A single grouping preserves the insertion order of the caller's label map.
    # Once validated, all rows of an index share the same nonempty string.
    checked = None
    pending = None
    if labels is not None and "checkpoint_id" in schema.names:
        columns = [key for key in columns if key != "checkpoint_id"]
        checked = labels.copy()
        try:
            checkpoint_labels(source.read(columns=["checkpoint_index", "checkpoint_id"], use_threads=False), checked)
        except InputError as exc:
            # Finish the actor read before exposing any label changes or errors.
            pending = exc
    base = 0
    for batch in source.iter_batches(columns=columns, batch_size=ACTOR_BATCH_ROWS, use_threads=False):
        if pending is None and len(targets):
            positions = pc.indices_nonzero(pc.is_in(batch[guid], targets))
            for ordinal, row in rows_at(batch, positions, base):
                if checked is not None:
                    row["checkpoint_id"] = checked[row["checkpoint_index"]]
                yield ordinal, row
        base += len(batch)
    if checked is not None:
        labels.update(checked)
        if pending is not None:
            raise pending


def _actors(export, saved, labels=None):
    path = export / ("checkpoint_actors.parquet" if saved else "actors.parquet")
    columns = [*COORDS, "class_path", "event"] + (["checkpoint_index"] if saved else [])
    buckets = defaultdict(Actors)
    with projected_file(path, columns, text_columns=("class_path", "event")) as source:
        if saved:
            columns.append("checkpoint_id")
            if labels is None:
                labels = {}
        rows = _actor_rows(source, columns, labels if saved else None)
        try:
            for ordinal, row in rows:
                buckets[row.get("checkpoint_index")].add(ordinal, row)
        except InputError:
            # Read errors and conflicting labels precede lifetime validation.
            for _ in rows:
                pass
            raise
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
    manifest = load_manifest(export)
    build, players = manifest["replay_build"], roster(manifest["players"])
    labels = {}
    declared = read_declarations(export, manifest, (*GROUPS, team_state.TEAM), labels=labels)
    scope, history, counts = main_history(export, build, players, declared)
    events = read_candidates(export, connection_events.ROUND_GROUP, connection_events.SWITCH_GROUP)
    evidence = connection_events.summarize((row for _, row in events), tuple(players), history.first_full_ms,
                                           scope.clears, history.flags)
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
    return run_export_check(__doc__, check, argv, error=lambda _:
                            "Could not verify the connection arrays or their independent evidence.")


if __name__ == "__main__":
    raise SystemExit(main())
