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

from wire_bits import InputError, column_rows, column_values, read_parquet, string_codes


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


def _join_keys(table, keys):
    """Pack the two checked u32s, keeping the path index as an independent witness."""
    scope = _coordinate(table, keys[0])
    ordinal = _coordinate(table, keys[1])
    if len(keys) == 3:
        _coordinate(table, keys[2])
    return pc.add(pc.multiply(scope, pa.scalar(1 << 32, pa.uint64())), ordinal)


def _selected_groups(groups, keys, select, slots):
    _require_keys(groups, *keys, "group_path")
    packed = _join_keys(groups, keys)
    # A duplicate in another path can still invalidate a selected group.
    counts = pc.value_counts(packed)
    repeated = counts.field("values").filter(pc.greater(counts.field("counts"), 1))
    conflicts = {value >> 32 for value in repeated.to_pylist()}
    mask = string_codes(groups["group_path"], select, pa.bool_())
    selected = {}
    for key, row in zip(column_values(packed.filter(mask)), column_rows(groups.filter(mask)), strict=True):
        selected[key] = CheckpointGroup(row[0], row[len(keys)], row[2] if len(keys) == 3 else None,
                                        row[-1] if slots else None)
    return selected, conflicts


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
        selected, conflicts = _selected_groups(g.read(columns=group_columns, use_threads=False),
                                                group_keys, select, slots)
        wanted = pa.array(list(selected), pa.uint64())
        by_index = list(selected.values())
        for batch in f.iter_batches(columns=field_columns, use_threads=False):
            _require_keys(batch, *field_columns)
            keys = _join_keys(batch, field_keys)
            if not selected:
                continue
            indices = pc.index_in(keys, value_set=wanted)
            if indices.null_count == len(indices):
                continue
            mask = indices.is_valid()
            members = batch.select(field_columns[2:]).filter(mask)
            for index, row in zip(column_values(indices.filter(mask)), column_rows(members), strict=True):
                group = by_index[index]
                if len(field_keys) == 3:
                    if group.path_index != row[0]:
                        conflicts.add(group.scope)
                        continue
                    row = row[1:]
                group.fields.append(row)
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
