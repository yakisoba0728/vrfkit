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
import pyarrow.parquet as pq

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


def _coordinate(table, name):
    """A checkpoint join coordinate is a u32 even in a wider Parquet column."""
    values = table[name]
    if values.type == pa.uint32():
        return values
    if len(values) and not pa.types.is_integer(values.type):
        raise InputError(f"expected integer {name} in a checkpoint table")
    try:
        return pc.cast(values, pa.uint32())
    except pa.ArrowInvalid as exc:
        raise InputError(f"out of range {name} in a checkpoint table") from exc


@dataclass
class CheckpointGroup:
    scope: int
    path: str
    path_index: int | None
    slots: int | None
    fields: list = field(default_factory=list)


def checkpoint_groups(export, select, *, slots=False, checksum=True, optional_key=None):
    """Return selected groups and the checkpoint indices with conflicting joins.

    Match by ordinal, cross-checking the path index. Some readers accept a
    reduced pair of tables with one coordinate omitted on *both* sides. A
    one-sided omission or a null key can never establish a declaration.
    Each reader decides how to handle conflicting scopes and repeated handles.
    """
    with (pq.ParquetFile(export / "checkpoint_export_groups.parquet", pre_buffer=False) as g,
          pq.ParquetFile(export / "checkpoint_export_fields.parquet", pre_buffer=False) as f):
        group_keys, field_keys = ["checkpoint_index"], ["checkpoint_index"]
        for left, right in (("ordinal", "group_ordinal"), ("path_name_index", "path_name_index")):
            if left in g.schema_arrow.names and right in f.schema_arrow.names:
                group_keys.append(left)
                field_keys.append(right)
            elif left != optional_key or left in g.schema_arrow.names or right in f.schema_arrow.names:
                raise InputError(f"missing checkpoint declaration key {left} or {right}")
        group_columns = [*group_keys, "group_path"]
        field_columns = [*field_keys, "handle", "rendered_name"]
        if checksum:
            field_columns.append("compatible_checksum")
        if slots:
            group_columns.append("declared_slots")
        for source, names in ((g, group_columns), (f, field_columns)):
            if missing := set(names).difference(source.schema_arrow.names):
                raise InputError(f"missing checkpoint declaration columns: {sorted(missing)}")
        groups = g.read(columns=group_columns, use_threads=False)
        fields = f.read(columns=field_columns, use_threads=False)
    _require_keys(groups, *group_keys, "group_path")
    _require_keys(fields, *field_columns)
    for table, keys in ((groups, group_keys), (fields, field_keys)):
        for name in keys:
            _coordinate(table, name)
    # Check all group keys before filtering. An unrelated group can share
    # the same ordinal as a selected group in a damaged table.
    selected, seen, conflicts = {}, set(), set()
    cross_check = len(group_keys) == 3
    for row in column_rows(groups):
        scope, ordinal = key = row[:2]
        if key in seen:
            conflicts.add(scope)
        seen.add(key)
        path = row[len(group_keys)]
        if select(path):
            selected[key] = CheckpointGroup(scope, path, row[2] if cross_check else None,
                                            row[-1] if slots else None)
    if selected and len(fields):
        ordinal = _coordinate(fields, field_keys[1])
        wanted = pa.array(sorted({key[1] for key in selected}), type=ordinal.type)
        for row in column_rows(fields.filter(pc.is_in(ordinal, value_set=wanted))):
            group = selected.get(row[:2])
            if group is None:
                continue
            if cross_check and group.path_index != row[2]:
                conflicts.add(group.scope)
                continue
            group.fields.append(row[len(field_keys):])
    return selected.values(), conflicts


def read_declarations(export, manifest, paths):
    """Return declarations by checkpoint index, using None for the main stream."""
    paths = frozenset(paths)
    scopes = {None: Declarations()}
    checkpoints, conflicts = checkpoint_groups(export, paths.__contains__, slots=True)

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

    for entry in checkpoints:
        group(entry.scope, entry.path, entry.slots)
        for handle, name, checksum in entry.fields:
            add(entry.scope, entry.path, handle, name, checksum)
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
