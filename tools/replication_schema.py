"""Join selected RepLayout and ClassNetCache declarations by stream.

The main manifest and each checkpoint are independent. Checkpoint IDs can
repeat, so the only cross-table key is checkpoint_index and group ordinal.
Reject an ambiguous scope without borrowing a declaration from another one.
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass, field
from itertools import repeat

import pyarrow.parquet as pq

from export_scan import declaration_groups, declaration_members
from wire_bits import (InputError, checkpoint_groups, checkpoint_labels, column_rows, column_values,
                       remember_checkpoint, require_projection, require_text_columns,
                       uint32_column)


@dataclass
class Declarations:
    members: dict = field(default_factory=dict)
    slots: dict = field(default_factory=dict)


def main_declarations(manifest, *, paths=None):
    """Main-stream groups with unique paths and handles, optionally scoped."""
    if paths is not None:
        paths = frozenset(paths)
    groups = {}
    for path, fields in declaration_groups(manifest):
        if paths is not None and path not in paths:
            continue
        if path in groups:
            raise ValueError("repeated group path in main declarations")
        members = groups[path] = {}
        for handle, name, checksum in declaration_members(fields):
            if handle in members:
                raise ValueError("repeated member handle in main declarations")
            members[handle] = (name, checksum)
    return groups


def read_declarations(export, manifest, paths, *, labels=None):
    """Return declarations by checkpoint index, using None for the main stream."""
    paths = frozenset(paths)
    scopes = {None: Declarations()}
    checkpoints, conflicts = checkpoint_groups(export, paths.__contains__, slots=True, labels=labels)

    def group(scope, path, slots):
        target = scopes.setdefault(scope, Declarations())
        if path in target.members:
            conflicts.add(scope)
        target.members[path] = {}
        target.slots[path] = slots

    def add(scope, path, handle, name, checksum):
        members = scopes[scope].members[path]
        if handle in members:
            conflicts.add(scope)
        members[handle] = (name, checksum)

    for path, fields in declaration_groups(manifest):
        if path in paths:
            group(None, path, None)
            for handle, name, checksum in declaration_members(fields):
                add(None, path, handle, name, checksum)

    for entry in checkpoints:
        if entry.slots is None:
            conflicts.add(entry.scope)
        group(entry.scope, entry.path, entry.slots)
        for handle, name, checksum in entry.fields:
            add(entry.scope, entry.path, handle, name, checksum)
    return {scope: declarations for scope, declarations in scopes.items() if scope not in conflicts}


def snapshot_index(row, labels):
    """Return a checked field key, sharing labels with declarations and registries."""
    if not remember_checkpoint(labels, row):
        raise InputError("invalid checkpoint_index or conflicting checkpoint_id")
    return row["checkpoint_index"]


def population_table(export, name, columns, checkpoint, labels):
    """Read a registry table with an optional snapshot ID in reduced exports."""
    keys = ["checkpoint_index", *columns] if checkpoint else list(columns)
    name = f"checkpoint_{name}" if checkpoint else name
    with pq.ParquetFile(export / f"{name}.parquet", pre_buffer=False) as source:
        require_projection(source, keys)
        table = source.read(columns=[*keys, "checkpoint_id"] if checkpoint else keys, use_threads=False)
    if checkpoint:
        checkpoint_labels(table, labels)
        table = table.select(keys)
    for column in columns:
        if column in ("path", "class_path", "event"):
            require_text_columns(table.schema, column)
        elif column in ("actor_net_guid", "net_guid", "outer_net_guid", "time_ms", "packet_id", "channel_index"):
            if uint32_column(table[column], column, name).null_count and column != "outer_net_guid":
                raise InputError(f"null {column} in {name}")
    return table


def registries(export, checkpoint, *, labels=None):
    """Final NetGUID paths and unique open classes per stream or snapshot.
    A missing or ambiguous class never manufactures an actor association."""
    labels = {} if labels is None else labels

    def rows(name, *columns):
        table = population_table(export, name, columns, checkpoint, labels)
        if checkpoint:
            return column_rows(table)
        return zip(repeat(None, len(table)), *(column_values(c) for c in table.columns), strict=True)

    guids = defaultdict(dict)
    for index, guid, path, outer in rows("net_guids", "net_guid", "path", "outer_net_guid"):
        registry = guids[index]
        if guid in registry:
            raise ValueError("NetGUID repeated in one registry")
        registry[guid] = (path, outer)
    actors = defaultdict(dict)
    conflicts = set()
    for index, guid, event, name in rows("actors", "actor_net_guid", "event", "class_path"):
        if event == "open":
            classes = actors[index]
            if classes.setdefault(guid, name) != name:
                conflicts.add((index, guid))
    # A statically placed actor can have an open with a null class path.
    # Remove conflicts so they can never pass that test.
    for index, guid in conflicts:
        del actors[index][guid]
    return guids, actors
