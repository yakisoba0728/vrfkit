"""Join selected RepLayout and ClassNetCache declarations by stream.

The main manifest and each checkpoint are independent. Checkpoint IDs can
repeat, so the only cross-table key is checkpoint_index and group ordinal.
Reject an ambiguous scope without borrowing a declaration from another one.
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass, field
from itertools import repeat

from atomic_io import path_exists
from export_scan import checkpoint_pair, declaration_groups, declaration_members, is_u32, property_groups
from wire_bits import (PROPERTY_SUFFIX, InputError, checkpoint_groups, checkpoint_labels, column_rows,
                       column_values, projected_file, remember_checkpoint, require_text_columns, uint32_column)


@dataclass
class Declarations:
    members: dict = field(default_factory=dict)
    slots: dict = field(default_factory=dict)


def resolved_members(export, manifest, path, *, names=None, fallback=None):
    """Return selected labels and the main signature for a checkpoint-compatible reader.

    Compare all spellings of a selected handle before filtering by name.
    Only an absent or empty main group can take labels from a checkpoint.
    """
    scopes = {}

    def add(scope, fields):
        if scope in scopes:
            raise InputError(f"{path} occurs twice in one declaration scope")
        local = scopes[scope] = {}
        for handle, name, *rest in fields:
            checksum = rest[0] if rest else None
            if not is_u32(handle) or (checksum is not None and not is_u32(checksum)):
                raise InputError(f"{path} declaration has an invalid handle or checksum")
            if not isinstance(name, str) or not name or handle in local:
                raise InputError(f"{path} declaration has no name or repeats a handle")
            local[handle] = PROPERTY_SUFFIX.sub("", name), checksum

    for fields in property_groups(manifest, path):
        add(None, fields)
    error = InputError(f"{path} checkpoint declaration tables are incomplete: "
                       "checkpoint_export_groups.parquet and checkpoint_export_fields.parquet must exist together")
    if checkpoint_pair(export, error, present=path_exists):
        groups, conflicts = checkpoint_groups(export, lambda group: group == path,
                                              checksum=None, optional_key="path_name_index")
        if conflicts:
            raise InputError(f"{path} checkpoint declarations conflict")
        for group in groups:
            add(group.scope, group.fields)

    selected = {h for fields in scopes.values() for h, (n, _) in fields.items() if names is None or n in names}
    main = scopes.get(None)
    result = {}
    for h in sorted(selected):
        spellings = {fields[h] for fields in scopes.values() if h in fields}
        labels = {name for name, _ in spellings}
        checksums = {crc for _, crc in spellings if crc is not None}
        if len(labels) != 1 or len(checksums) > 1:
            raise InputError(f"{path} handle {h} is declared as conflicting names or checksums")
        if main and h not in main:
            continue
        result[h], = labels
        if not main and fallback is not None:
            fallback.append(h)
    return result, main or {}


def _main_groups(manifest, paths):
    for path, fields in declaration_groups(manifest):
        if paths is None or path in paths:
            yield path, declaration_members(fields)


def main_declarations(manifest, *, paths=None):
    """Main-stream groups with unique paths and handles, optionally scoped."""
    if paths is not None:
        paths = frozenset(paths)
    groups = {}
    for path, fields in _main_groups(manifest, paths):
        if path in groups:
            raise ValueError("repeated group path in main declarations")
        members = groups[path] = {}
        for handle, name, checksum in fields:
            if handle in members:
                raise ValueError("repeated member handle in main declarations")
            members[handle] = (name, checksum)
    return groups


def read_declarations(export, manifest, paths, *, labels=None):
    """Return declarations by checkpoint index, using None for the main stream."""
    paths = frozenset(paths)
    scopes = {None: Declarations()}
    checkpoints, conflicts = checkpoint_groups(export, paths.__contains__, slots=True, labels=labels)

    def add(scope, path, slots, fields):
        target = scopes.setdefault(scope, Declarations())
        if path in target.members or (scope is not None and slots is None):
            conflicts.add(scope)
        members = target.members[path] = {}
        target.slots[path] = slots
        for handle, name, checksum in fields:
            if handle in members:
                conflicts.add(scope)
            members[handle] = (name, checksum)

    for path, fields in _main_groups(manifest, paths):
        add(None, path, None, fields)
    for entry in checkpoints:
        add(entry.scope, entry.path, entry.slots, entry.fields)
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
    with projected_file(export / f"{name}.parquet", keys) as source:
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
