"""Join selected RepLayout and ClassNetCache declarations by stream.

The main manifest and each checkpoint are independent. Checkpoint IDs can
repeat, so the only cross-table key is checkpoint_index and group ordinal.
Reject an ambiguous scope without borrowing a declaration from another one.
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass, field
from itertools import repeat

import pyarrow as pa
import pyarrow.compute as pc

from wire_bits import InputError, column_rows, column_values, read_parquet


@dataclass
class Declarations:
    members: dict = field(default_factory=dict)
    slots: dict = field(default_factory=dict)


def main_declarations(manifest):
    """All main-stream groups. Both a path and a handle must be unique."""
    groups = {}
    for group in manifest["net_field_export_groups"]:
        path = group["path"]
        if path in groups:
            raise ValueError("repeated group path in main declarations")
        members = groups[path] = {}
        for f in group["fields"]:
            handle = f["handle"]
            if handle in members:
                raise ValueError("repeated member handle in main declarations")
            members[handle] = (f["name"], f["compatible_checksum"])
    return groups


def _require_keys(table, *columns):
    for column in columns:
        if table[column].null_count:
            raise InputError(f"null {column} in a checkpoint table")


def read_declarations(export, manifest, paths):
    """Return declarations by checkpoint index, using None for the main stream."""
    scopes = {None: Declarations()}
    conflicts = set()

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

    for entry in manifest["net_field_export_groups"]:
        path = entry["path"]
        if path in paths:
            group(None, path, None)
            for f in entry["fields"]:
                add(None, path, f["handle"], f["name"], f["compatible_checksum"])

    groups = read_parquet(export / "checkpoint_export_groups.parquet",
                          columns=["checkpoint_index", "ordinal", "path_name_index", "group_path",
                                   "declared_slots"])
    _require_keys(groups, "checkpoint_index", "ordinal", "path_name_index")
    # Another path can share a selected key in a damaged table. Detect
    # collisions before filtering, and reject only the affected snapshots.
    seen = set()
    for key in zip(column_values(groups["checkpoint_index"]), column_values(groups["ordinal"])):
        if key in seen:
            conflicts.add(key[0])
        seen.add(key)
    groups = groups.filter(pc.is_in(groups["group_path"], value_set=pa.array(sorted(paths))))
    selected = {}
    for i, ordinal, index, path, slots in column_rows(groups):
        selected[i, ordinal] = (path, index)
        group(i, path, slots)
    fields = read_parquet(export / "checkpoint_export_fields.parquet",
                          columns=["checkpoint_index", "group_ordinal", "path_name_index",
                                   "handle", "rendered_name", "compatible_checksum"])
    _require_keys(fields, "checkpoint_index", "group_ordinal", "path_name_index")
    # Reduce the rows in Arrow, then recheck both coordinates in Python.
    fields = fields.filter(pc.is_in(fields["group_ordinal"], value_set=pc.unique(groups["ordinal"])))
    for i, ordinal, name_index, handle, name, checksum in column_rows(fields):
        pair = selected.get((i, ordinal))
        if pair is not None:
            path, index = pair
            if index != name_index:
                conflicts.add(i)
            add(i, path, handle, name, checksum)
    return {scope: declarations for scope, declarations in scopes.items() if scope not in conflicts}


def registries(export, checkpoint):
    """Final NetGUID paths and unique open classes per stream or snapshot.
    A missing or ambiguous class never manufactures an actor association."""
    prefix = "checkpoint_" if checkpoint else ""
    keys = ["checkpoint_index"] if checkpoint else []

    def rows(name, *columns):
        table = read_parquet(export / f"{prefix}{name}.parquet", columns=[*keys, *columns])
        _require_keys(table, *keys)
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
