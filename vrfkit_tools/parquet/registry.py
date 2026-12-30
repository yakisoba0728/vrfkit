"""Column-wise registry checks shared by scoped declarations and actor joins."""
from __future__ import annotations

from collections import defaultdict
from itertools import repeat

from ..core.columnar import column_values
from ..wire import InputError
from ._io import check_cancel
from .reader import projected_file, require_projection, require_text_columns, u32_column


def _batches(source, table, columns, text, *, required=()):
    with projected_file(source.table(table)) as reader:
        schema = reader.schema_arrow
        names = set(schema.names)
        require_projection(reader, required)
        require_text_columns(schema, *(key for key in text if key in names))
        selected = [key for key in columns if key in names]
        for batch in reader.iter_batches(columns=selected, use_threads=False):
            check_cancel()
            if len(batch):
                yield batch, names


def _labels(batch, scopes, labels):
    if "checkpoint_id" in batch.schema.names:
        for key, label in zip(scopes, column_values(batch["checkpoint_id"]), strict=True):
            if not label or labels.setdefault(key, label) != label:
                raise InputError("invalid or conflicting checkpoint_id")


def guid_batches(source, *, checkpoint=False, labels=None, wanted=None):
    """Check every scope index before selecting the requested populations."""
    import pyarrow as pa
    import pyarrow.compute as pc

    table = "checkpoint_net_guids" if checkpoint else "net_guids"
    columns = ("net_guid", "path", "outer_net_guid")
    if checkpoint:
        columns += ("checkpoint_index",)
    required = columns if wanted is None else ()
    scopes = None
    if checkpoint:
        columns += ("checkpoint_id",)
        labels = {} if labels is None else labels
    selected = None if wanted is None else pa.array(sorted(wanted), pa.uint32())
    for batch, names in _batches(source, table, columns, ("path", "checkpoint_id"), required=required):
        if checkpoint:
            if "checkpoint_index" not in names:
                raise InputError("missing checkpoint index")
            keys = u32_column(batch, "checkpoint_index", source=table)
            if selected is not None:
                keep = pc.is_in(keys, value_set=selected)
                if not pc.all(keep).as_py():
                    batch = batch.filter(keep)
                    if not len(batch):
                        continue
                    keys = keys.filter(keep)
            scopes = keys.to_numpy().tolist()
            _labels(batch, scopes, labels)
        if not {"net_guid", "path", "outer_net_guid"} <= names:
            raise InputError("incomplete NetGUID row")
        guids = u32_column(batch, "net_guid", source=table).to_numpy().tolist()
        outers = batch["outer_net_guid"]
        if outers.null_count != len(batch):
            outers = u32_column(batch, "outer_net_guid", source=table, nullable=True)
        values = zip(column_values(batch["path"]), column_values(outers), strict=True)
        yield scopes, guids, values


def scoped_guids(source, labels, *, wanted=None):
    groups = defaultdict(dict)
    if wanted is not None:
        groups.update((scope, {}) for scope in wanted)
    for scopes, guids, values in guid_batches(source, checkpoint=True, labels=labels, wanted=wanted):
        for scope, guid, value in zip(scopes, guids, values, strict=True):
            entries = groups[scope]
            if guid in entries:
                raise InputError("duplicate checkpoint NetGUID")
            entries[guid] = value
    return groups


def checkpoint_members(source, labels, *, allow_missing_checksum=False, strict=False, compact=False):
    """Validate all physical members, including rows outside the retained class paths."""
    table = "checkpoint_export_fields"
    columns = ("checkpoint_index", "checkpoint_id", "path_name_index", "group_ordinal",
               "handle", "slot", "rendered_name", "compatible_checksum")
    parent = "path_name_index" if compact else "group_ordinal"
    required = {"checkpoint_index", parent, "handle", "rendered_name"}
    if strict:
        required.add("path_name_index")
    if not allow_missing_checksum:
        required.add("compatible_checksum")

    def numbers(batch, key):
        return u32_column(batch, key, source=table).to_numpy().tolist()

    for batch, names in _batches(source, table, columns, ("checkpoint_id", "rendered_name")):
        if not required <= names:
            raise InputError("incomplete checkpoint member")
        scopes = numbers(batch, "checkpoint_index")
        _labels(batch, scopes, labels)
        size = len(batch)
        parents, handles = numbers(batch, parent), numbers(batch, "handle")
        indices = repeat(None, size)
        if strict:
            indices = parents if compact else numbers(batch, "path_name_index")
        elif "path_name_index" in names:
            indices = column_values(batch["path_name_index"])
        slots = numbers(batch, "slot") if strict and "slot" in names else handles
        checksums = numbers(batch, "compatible_checksum") if "compatible_checksum" in names else repeat(None, size)
        fields = column_values(batch["rendered_name"])
        if None in fields or (not strict and "" in fields):
            raise InputError("missing checkpoint member name")
        yield from zip(scopes, parents, indices, handles, slots, fields, checksums, strict=True)
