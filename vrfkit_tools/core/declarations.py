"""Native sparse declarations and physical checkpoint joins.

Group ordinal is local to a single checkpoint. Callers decide whether a
conflict should disqualify a stream or appear in an audit report.
"""

from __future__ import annotations

import re
from collections import defaultdict
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

from . import atomic_io as io
from .catalog import Declaration
from .columnar import records, table
from .errors import InvalidInput, require
from .privacy import unsigned

STREAMS = ("main", "checkpoint")
_GENERATED = re.compile(
    r"(?:\..+\.vrfkit-(?:staging|previous)-[0-9]+-[0-9]+|\.working-[a-z0-9_]{8})", re.DOTALL
)
_COORDS = {"checkpoint_index", "checkpoint_id"}
_SURROGATE = re.compile(r"[\ud800-\udfff]")


def generated(name: str) -> bool:
    return bool(_GENERATED.fullmatch(name))


def uint(value: object, maximum: int = 0xFFFFFFFF) -> int:
    if not unsigned(value, maximum):
        raise InvalidInput("invalid unsigned integer")
    return value


def word(value: object) -> str:
    if type(value) is not str or not value or (not value.isascii() and _SURROGATE.search(value)):
        raise InvalidInput("invalid declaration")
    return value


def sequence(value: object) -> list:
    if type(value) is not list:
        raise InvalidInput("expected rows")
    return value


@dataclass(frozen=True, slots=True)
class Group:
    path: str
    size: int | None
    fields: tuple[Declaration, ...]
    snapshot: int | None = None


def _member(row: dict, *, path: str, size: int | None, saved: bool, issues: set[str]) -> Declaration:
    handle, crc = uint(row["handle"]), uint(row["compatible_checksum"])
    name = word(row["rendered_name" if saved else "name"])
    if (
        size is not None
        and handle >= size
        or "slot" in row
        and (not unsigned(row["slot"]) or row["slot"] != handle)
    ):
        issues.add("invalid_slot")
    kind = row.get("field_type")
    return Declaration(path, name, handle, crc, "" if kind is None else word(kind))


def snapshots(data: list, issues: set[str]) -> Iterator[Group]:
    seen = set()
    for raw in sequence(data):
        path = word(raw["path"])
        if path in seen:
            issues.add("duplicate_group")
        seen.add(path)
        size = uint(raw["declared_slots"]) if "declared_slots" in raw else None
        members = tuple(
            _member(row, path=path, size=size, saved=False, issues=issues) for row in sequence(raw["fields"])
        )
        if len({item.handle for item in members}) != len(members):
            issues.add("duplicate_handle")
        yield Group(path, size, members)


def checkpoint_index(row: dict, labels: dict[int, str] | None) -> int:
    index = uint(row["checkpoint_index"])
    if labels is not None:
        label = word(row["checkpoint_id"])
        require(labels.setdefault(index, label) == label, "inconsistent checkpoint label")
    return index


def check_scope(path: Path, *, saved: bool) -> set[str]:
    with table(path) as source:
        names = set(source.schema_arrow.names)
    require(names & _COORDS == (_COORDS if saved else set()), "invalid table scope")
    return names


def checkpoint_groups(
    directory: Path, issues: set[str], *, labels: dict[int, str] | None = None, paths: set[str] | None = None
) -> Iterator[Group]:
    left = directory / "checkpoint_export_groups.parquet"
    right = directory / "checkpoint_export_fields.parquet"
    left_keys = ["checkpoint_index", "ordinal", "group_path"]
    right_keys = ["checkpoint_index", "group_ordinal", "handle", "compatible_checksum", "rendered_name"]
    if labels is not None:
        left_keys.extend(("checkpoint_id", "declared_slots"))
        right_keys.append("checkpoint_id")
    with table(left, required=left_keys) as groups, table(right, required=right_keys) as members:
        indexed = ["path_name_index" in f.schema_arrow.names for f in (groups, members)]
        if indexed[0] != indexed[1]:
            issues.add("incomplete_path_indices")
        if all(indexed):
            left_keys.append("path_name_index")
            right_keys.append("path_name_index")
        if "declared_slots" in groups.schema_arrow.names and "declared_slots" not in left_keys:
            left_keys.append("declared_slots")
        right_keys.extend(k for k in ("slot", "field_type") if k in members.schema_arrow.names)
    by_key, seen = {}, set()
    for group in records(left, left_keys):
        index = checkpoint_index(group, labels)
        key = index, uint(group["ordinal"])
        require(key not in by_key, "duplicate checkpoint group ordinal")
        path = word(group["group_path"])
        if (index, path) in seen:
            issues.add("duplicate_group")
        seen.add((index, path))
        size = uint(group["declared_slots"]) if "declared_slots" in group else None
        by_key[key] = path, size, group.get("path_name_index")
    fields = defaultdict(list)
    check_indices = all(indexed)
    for row in records(right, right_keys):
        key = checkpoint_index(row, labels), uint(row["group_ordinal"])
        require(key in by_key, "orphan checkpoint declaration")
        path, size, parent = by_key[key]
        if paths is not None and path not in paths:
            continue
        if check_indices and (
            not unsigned(parent) or not unsigned(row["path_name_index"]) or parent != row["path_name_index"]
        ):
            issues.add("checkpoint_index_conflict")
        fields[key].append(_member(row, path=path, size=size, saved=True, issues=issues))
    for key, (path, size, _) in by_key.items():
        if paths is None or path in paths:
            members = fields.pop(key, ())
            if len({member.handle for member in members}) != len(members):
                issues.add("duplicate_handle")
            yield Group(path, size, tuple(members), key[0])


def declaration_pair(directory: Path, issues: set[str]) -> bool:
    present = [io.is_file(directory / f"checkpoint_export_{key}.parquet") for key in ("groups", "fields")]
    if any(present) and not all(present):
        issues.add("incomplete_checkpoint_pair")
    return all(present)
