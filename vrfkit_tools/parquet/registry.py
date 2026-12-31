"""Column-wise registry checks shared by scoped declarations and actor joins."""
from __future__ import annotations

from collections import defaultdict
from itertools import repeat

from ..core.columnar import column_values
from ..wire import InputError
from ._io import check_cancel
from .reader import pair_selector, projected_file, require_projection, require_text_columns, u32_column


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
    if "checkpoint_id" not in batch.schema.names:
        return
    import numpy as np
    import pyarrow as pa

    ids = batch["checkpoint_id"]
    if ids.null_count:
        raise InputError("invalid or conflicting checkpoint_id")
    # Consecutive repetitions of a (scope, label) pair need a single
    # dictionary lookup. Keep a change to either side, even within a scope.
    keys = scopes.to_numpy()
    encoded = ids if isinstance(ids, pa.DictionaryArray) else ids.dictionary_encode()
    codes = encoded.indices.to_numpy()
    changes = (keys[1:] != keys[:-1]) | (codes[1:] != codes[:-1])
    starts = [0, *(np.flatnonzero(changes) + 1).tolist()]
    for key, label in zip(keys[starts].tolist(), column_values(ids.take(starts)), strict=True):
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
            _labels(batch, keys, labels)
            scopes = keys.to_numpy().tolist()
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


def selected_headers(source, labels, paths, *, compact):
    """Validate every header, keeping only those required by a strict slot join."""
    table = "checkpoint_export_groups"
    columns = ("checkpoint_index", "checkpoint_id", "ordinal", "path_name_index", "group_path", "declared_slots")
    required = set(columns) - {"checkpoint_id"}
    if compact:
        required.remove("ordinal")
    seen, groups = set(), {}
    for batch, names in _batches(source, table, columns, ("checkpoint_id", "group_path")):
        if not required <= names:
            raise InputError("incomplete checkpoint group")
        scopes = u32_column(batch, "checkpoint_index", source=table)
        _labels(batch, scopes, labels)
        indices = column_values(u32_column(batch, "path_name_index", source=table))
        parents = indices if compact else column_values(u32_column(batch, "ordinal", source=table))
        slots = batch["declared_slots"]
        if slots.null_count != len(batch):
            slots = u32_column(batch, "declared_slots", source=table, nullable=True)
        headers = zip(column_values(scopes), parents, indices, column_values(batch["group_path"]),
                      column_values(slots), strict=True)
        for scope, parent, index, path, limit in headers:
            key = scope, parent
            if key in seen or path is None:
                raise InputError("ambiguous checkpoint group")
            seen.add(key)
            if path in paths:
                groups[key] = path, index, limit, []
    return groups


def checkpoint_members(source, labels, *, allow_missing_checksum=False, strict=False, compact=False, selected=None):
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

    choose = None if selected is None else pair_selector(selected, "checkpoint_index", parent, source=table)

    for batch, names in _batches(source, table, columns, ("checkpoint_id", "rendered_name")):
        if not required <= names:
            raise InputError("incomplete checkpoint member")
        scopes = u32_column(batch, "checkpoint_index", source=table)
        _labels(batch, scopes, labels)
        parents = u32_column(batch, parent, source=table)
        handles = u32_column(batch, "handle", source=table)
        indices = None
        if "path_name_index" in names:
            indices = u32_column(batch, "path_name_index", source=table) if strict else batch["path_name_index"]
        slots = u32_column(batch, "slot", source=table) if "slot" in names else handles
        if not handles.equals(slots):
            raise InputError("conflicting checkpoint slot")
        checksums = u32_column(batch, "compatible_checksum", source=table) if "compatible_checksum" in names else None
        fields = column_values(batch["rendered_name"])
        if None in fields or (not strict and "" in fields):
            raise InputError("missing checkpoint member name")
        # A selective strict join still validates every coordinate and name
        # before discarding any members outside the requested group paths.
        data = (scopes, parents, indices, handles, slots, checksums)
        if choose is not None:
            import pyarrow.compute as pc

            hits = pc.indices_nonzero(choose(batch))
            if not len(hits):
                continue
            data = tuple(a.take(hits) if a is not None else None for a in data)
            fields = map(fields.__getitem__, column_values(hits))
        values = (column_values(a) if a is not None else repeat(None, len(data[0])) for a in data)
        scopes, parents, indices, handles, slots, checksums = values
        yield from zip(scopes, parents, indices, handles, slots, fields, checksums, strict=True)
