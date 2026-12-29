"""Keep main and checkpoint declarations in separate, explicitly keyed populations."""
from __future__ import annotations

from collections.abc import Iterable, Iterator
from dataclasses import dataclass
from pathlib import Path

from ..wire import PROPERTY_SUFFIX, InputError, is_u32, require_u32_keys
from .reader import Export

MemberMap = dict[int, tuple[str, int]]
Signature = dict[str, MemberMap]
_SCOPE = ("checkpoint_index", "checkpoint_id", "path_name_index")
_GROUP_COLUMNS = (*_SCOPE, "ordinal", "group_path", "declared_slots")
_MEMBER_COLUMNS = (*_SCOPE, "group_ordinal", "handle", "slot", "rendered_name", "compatible_checksum")


def declaration_groups(info: dict, *, allow_missing_fields: bool = False) -> Iterator[tuple[str, list]]:
    records = info.get("net_field_export_groups")
    if type(records) is not list:
        raise InputError("manifest has no net_field_export_groups list")
    for record in records:
        if type(record) is not dict or not isinstance(record.get("path"), str) or not record["path"]:
            raise InputError("invalid group declaration")
        fields = record.get("fields", [] if allow_missing_fields else None)
        if not isinstance(fields, list) or not all(isinstance(item, dict) for item in fields):
            raise InputError("invalid field declarations")
        yield record["path"], fields


def declaration_members(fields, *, partial=False):
    for item in fields:
        for key, check in (("handle", is_u32), ("name", lambda x: isinstance(x, str)),
                           ("compatible_checksum", is_u32)):
            if (key in item or not partial) and not check(item.get(key)):
                raise InputError("invalid declaration " + key)
        yield item.get("handle"), item.get("name"), item.get("compatible_checksum")


def declaration_index(members, duplicate="repeated member handle", *, missing=None, unique=()) -> MemberMap:
    result = {}
    for handle, name, crc in members:
        if handle is None and missing:
            raise InputError(missing)
        if handle in result:
            raise InputError(duplicate)
        if (name, crc) in unique and (name, crc) in result.values():
            raise InputError("duplicate top-level parameter declaration")
        result[handle] = name, crc
    return result


def main_declarations(manifest: dict, *, paths: Iterable[str] | None = None) -> Signature:
    selection = None if paths is None else set(paths)
    registry = {}
    for group, members in declaration_groups(manifest):
        if selection is not None and group not in selection:
            continue
        if group in registry:
            raise InputError("repeated group path in main declarations")
        registry[group] = declaration_index(declaration_members(members))
    return registry


def snapshot_index(row, labels: dict[int, str]) -> int:
    key, label = row.get("checkpoint_index"), row.get("checkpoint_id")
    if not is_u32(key) or not isinstance(label, str) or not label or labels.setdefault(key, label) != label:
        raise InputError("invalid checkpoint_index or conflicting checkpoint_id")
    return key


def _scope(i, row, table, labels):
    if "checkpoint_id" in row:
        return snapshot_index(row, labels)
    require_u32_keys(i, row, table, "checkpoint_index")
    return row["checkpoint_index"]


@dataclass(frozen=True, slots=True)
class Declarations:
    members: Signature
    slots: dict[str, int | None]


def checkpoint_groups(export: Export, *, labels=None, allow_missing_checksum=False, paths=None):
    groups, fields = "checkpoint_export_groups", "checkpoint_export_fields"
    if export.has(groups) != export.has(fields):
        raise InputError("checkpoint declaration tables are incomplete")
    if not export.has(groups):
        return
    labels = {} if labels is None else labels

    registry = {}
    for i, row in export.records(groups, _GROUP_COLUMNS, required=(), text=("group_path", "checkpoint_id")):
        key = _scope(i, row, groups, labels), row.get("ordinal")
        require_u32_keys(i, row, groups, "ordinal")
        if key in registry or not row.get("group_path"):
            raise InputError("ambiguous checkpoint group")
        wanted = paths is None or row["group_path"] in paths
        registry[key] = (row, [] if wanted else None)
    for i, row in export.records(fields, _MEMBER_COLUMNS, required=(), text=("rendered_name", "checkpoint_id")):
        key = _scope(i, row, fields, labels), row.get("group_ordinal")
        require_u32_keys(i, row, fields, "group_ordinal", "handle")
        if key not in registry:
            raise InputError("orphan checkpoint field")
        parent, members = registry[key]
        if parent.get("path_name_index") != row.get("path_name_index"):
            raise InputError("conflicting checkpoint group path index")
        if not allow_missing_checksum or "compatible_checksum" in row:
            require_u32_keys(i, row, fields, "compatible_checksum")
        if not row.get("rendered_name"):
            raise InputError("missing checkpoint member name")
        # Validate every physical join, including declarations we do not retain.
        if members is not None:
            members.append((row["handle"], row["rendered_name"], row.get("compatible_checksum")))
    for (scope_id, _), (record, members) in registry.items():
        if members is not None:
            yield scope_id, record["group_path"], record.get("declared_slots"), members


def read_declarations(export, manifest, paths, *, labels=None):
    wanted = set(paths)
    scopes = {None: Declarations(main_declarations(manifest, paths=wanted), {})}
    rejected = set()
    for key, group, slots, fields in checkpoint_groups(Export(Path(export), manifest), labels=labels, paths=wanted):
        local = scopes.setdefault(key, Declarations({}, {}))
        if not is_u32(slots) or group in local.members:
            rejected.add(key)
            continue
        try:
            local.members[group] = declaration_index(fields)
            local.slots[group] = slots
        except InputError:
            rejected.add(key)
    return {k: v for k, v in scopes.items() if k not in rejected}


def resolved_members(export, manifest, path, *, names=None, fallback=None):
    """Labels may fall back to a saved declaration only for an absent or empty main group."""
    scopes = {}

    def register(scope, members):
        if scope in scopes:
            raise InputError("duplicate declaration scope")
        fields = declaration_index(members)
        if any(not is_u32(h) or not n or not isinstance(n, str) or (c is not None and not is_u32(c))
               for h, (n, c) in fields.items()):
            raise InputError("invalid member declaration")
        scopes[scope] = {h: (PROPERTY_SUFFIX.sub("", n), c) for h, (n, c) in fields.items()}

    if "net_field_export_groups" in manifest:
        for key, fields in declaration_groups(manifest):
            if key == path:
                register(None, declaration_members(fields, partial=True))
    for scope, _, _, members in checkpoint_groups(Export(Path(export), manifest),
                                                  allow_missing_checksum=True, paths={path}):
        register(scope, members)
    main = scopes.get(None, {})
    selected = {h for mapping in scopes.values() for h, (name, _) in mapping.items()
                if names is None or name in names}
    labels = {}
    for h in sorted(selected):
        identities = {mapping[h] for mapping in scopes.values() if h in mapping}
        words = {name for name, _ in identities}
        if len(words) != 1 or len({crc for _, crc in identities if crc is not None}) > 1:
            raise InputError("conflicting names or checksums for a selected handle")
        if not main or h in main:
            labels[h] = next(iter(words))
            if not main and fallback is not None:
                fallback.append(h)
    return labels, main

def registries(source, checkpoint=False, *, labels=None):
    """Index unique open classes and final GUID labels for each independent population."""
    from collections import defaultdict

    if not isinstance(source, Export):
        source = Export.open(source, optional=True)
    labels = {} if labels is None else labels
    guids, classes = defaultdict(dict), defaultdict(dict)
    ambiguous = set()
    for table, keys in (("net_guids", ("net_guid", "path", "outer_net_guid")),
                        ("actors", ("actor_net_guid", "event", "class_path"))):
        if checkpoint:
            table = "checkpoint_" + table
            keys = (*keys, "checkpoint_index")
        columns = (*keys, "checkpoint_id") if checkpoint else keys
        for i, row in source.records(table, columns, required=keys, text=("path", "class_path", "event", "checkpoint_id")):
            scope = _scope(i, row, table, labels) if checkpoint else None
            require_u32_keys(i, row, table, keys[0])
            guid = row[keys[0]]
            if keys[0] == "net_guid":
                if row["outer_net_guid"] is not None:
                    require_u32_keys(i, row, table, "outer_net_guid")
                if guid in guids[scope]:
                    raise InputError("NetGUID repeated in one registry")
                guids[scope][guid] = row["path"], row["outer_net_guid"]
            elif row["event"] == "open" and classes[scope].setdefault(guid, row["class_path"]) != row["class_path"]:
                ambiguous.add((scope, guid))
    for scope, guid in ambiguous:
        del classes[scope][guid]
    return guids, classes


def selected_declarations(source: Export, paths, *, optional_ordinal=False) -> Iterator[tuple]:
    """Validate both sides of a checkpoint join, including the original field slots.

    Older group tables can lack ordinals. In that format both tables need to
    carry the path index instead. Identity comes from the group table alone.
    """
    from .reader import projected_file

    tables = ("checkpoint_export_groups", "checkpoint_export_fields")
    columns = []
    for table in tables:
        with projected_file(source.table(table)) as file:
            columns.append(set(file.schema_arrow.names))
    absent = ("ordinal" not in columns[0], "group_ordinal" not in columns[1])
    compact = optional_ordinal and all(absent)
    if any(absent) and not compact:
        raise InputError("missing checkpoint declaration ordinal")
    labels, groups = {}, {}

    def identity(i, table, row, ordinal):
        key = _scope(i, row, table, labels)
        require_u32_keys(i, row, table, "path_name_index", ordinal)
        return key, row[ordinal]

    g = "path_name_index" if compact else "ordinal"
    f = "path_name_index" if compact else "group_ordinal"
    for i, row in source.records(tables[0], _GROUP_COLUMNS, required=(), text=("checkpoint_id", "group_path")):
        key = identity(i, tables[0], row, g)
        if key in groups or row.get("group_path") is None:
            raise InputError("ambiguous checkpoint group")
        if "declared_slots" not in row or (row["declared_slots"] is not None and not is_u32(row["declared_slots"])):
            raise InputError("invalid checkpoint slot count")
        groups[key] = row, []
    for i, row in source.records(tables[1], _MEMBER_COLUMNS, required=(), text=("checkpoint_id", "rendered_name")):
        key = identity(i, tables[1], row, f)
        require_u32_keys(i, row, tables[1], "handle", "compatible_checksum")
        if "slot" in row:
            require_u32_keys(i, row, tables[1], "slot")
        if row.get("rendered_name") is None:
            raise InputError("invalid checkpoint field name")
        if key not in groups:
            continue
        header, fields = groups[key]
        if header["group_path"] not in paths:
            continue
        index, limit = row["handle"], header["declared_slots"]
        if (row["path_name_index"] != header["path_name_index"] or row.get("slot", index) != index
                or (limit is not None and index >= limit)):
            raise InputError("conflicting checkpoint slot")
        fields.append((index, row["rendered_name"], row["compatible_checksum"]))
    for (scope, _), (header, fields) in groups.items():
        if header["group_path"] in paths:
            yield scope, header["group_path"], header["declared_slots"], fields
