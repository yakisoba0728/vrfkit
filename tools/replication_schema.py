"""Join selected RepLayout and ClassNetCache declarations by stream.

The main manifest and each checkpoint are independent. Checkpoint IDs can
repeat, so the only cross-table key is checkpoint_index and group ordinal.
Reject an ambiguous scope without borrowing a declaration from another one.
"""
from __future__ import annotations

from dataclasses import dataclass, field

import pyarrow as pa
import pyarrow.compute as pc

from wire_bits import read_parquet


@dataclass
class Declarations:
    members: dict = field(default_factory=dict)
    slots: dict = field(default_factory=dict)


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
    groups = groups.filter(pc.is_in(groups["group_path"], value_set=pa.array(sorted(paths))))
    selected = {}
    for row in groups.to_pylist():
        i, path = row["checkpoint_index"], row["group_path"]
        key = (i, row["ordinal"])
        if key in selected:
            conflicts.add(i)
        selected[key] = (path, row["path_name_index"])
        group(i, path, row["declared_slots"])
    fields = read_parquet(export / "checkpoint_export_fields.parquet",
                          columns=["checkpoint_index", "group_ordinal", "path_name_index",
                                   "handle", "rendered_name", "compatible_checksum"])
    # Reduce the rows in Arrow, then recheck both coordinates in Python.
    fields = fields.filter(pc.is_in(fields["group_ordinal"], value_set=pc.unique(groups["ordinal"])))
    for row in fields.to_pylist():
        i = row["checkpoint_index"]
        pair = selected.get((i, row["group_ordinal"]))
        if pair is not None:
            path, index = pair
            if index != row["path_name_index"]:
                conflicts.add(i)
            add(i, path, row["handle"], row["rendered_name"], row["compatible_checksum"])
    return {scope: declarations for scope, declarations in scopes.items() if scope not in conflicts}
