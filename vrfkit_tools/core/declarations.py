"""Native sparse declarations and physical checkpoint joins.

Group ordinal is local to a single checkpoint. Callers decide whether a
conflict should disqualify a stream or appear in an audit report.
"""

from __future__ import annotations

import re
from collections import defaultdict
from collections.abc import Iterator
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

from . import atomic_io as io
from .catalog import Declaration
from .columnar import table, value_rows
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


def _member(path, size, name, handle, crc, kind, slot, issues) -> Declaration:
    handle, crc = uint(handle), uint(crc)
    if size is not None and handle >= size or not unsigned(slot) or slot != handle:
        issues.add("invalid_slot")
    return Declaration(path, word(name), handle, crc, "" if kind is None else word(kind))


def snapshots(data: list, issues: set[str]) -> Iterator[Group]:
    seen = set()
    for raw in sequence(data):
        path = word(raw["path"])
        if path in seen:
            issues.add("duplicate_group")
        seen.add(path)
        size = uint(raw["declared_slots"]) if "declared_slots" in raw else None
        members = tuple(
            _member(path, size, row["name"], row["handle"], row["compatible_checksum"], row.get("field_type"),
                    row.get("slot", row["handle"]), issues)
            for row in sequence(raw["fields"])
        )
        if len({item.handle for item in members}) != len(members):
            issues.add("duplicate_handle")
        yield Group(path, size, members)


def checked_index(index, label, labels: dict[int, str] | None) -> int:
    index = uint(index)
    if labels is not None:
        label = word(label)
        require(labels.setdefault(index, label) == label, "inconsistent checkpoint label")
    return index


def checkpoint_index(row: dict, labels: dict[int, str] | None) -> int:
    return checked_index(row["checkpoint_index"], row.get("checkpoint_id"), labels)


def check_scope(path: Path, *, saved: bool) -> set[str]:
    with table(path) as source:
        names = set(source.schema_arrow.names)
    require(names & _COORDS == (_COORDS if saved else set()), "invalid table scope")
    return names


def checkpoint_groups(
    directory: Path, issues: set[str], *, labels: dict[int, str] | None = None, paths: set[str] | None = None
) -> Iterator[Group]:
    """Validate every physical parent join, even for groups excluded by the path filter."""
    left = directory / "checkpoint_export_groups.parquet"
    right = directory / "checkpoint_export_fields.parquet"
    left_keys = ("checkpoint_index", "ordinal", "group_path", "checkpoint_id", "declared_slots", "path_name_index")
    right_keys = ("checkpoint_index", "group_ordinal", "handle", "compatible_checksum", "rendered_name",
                  "checkpoint_id", "path_name_index", "slot", "field_type")
    by_key, seen = {}, set()
    fields = defaultdict(list)
    # Physical scope, ordinal and parent indices are always checked below.
    # A repeated member must agree on every value and its type, including the
    # declared size and slot. All conflicts feed this scan's single issues set.
    @lru_cache(maxsize=8192, typed=True)
    def member(path, size, name, handle, crc, kind, slot):
        return _member(path, size, name, handle, crc, kind, slot, issues)

    with table(left) as groups, table(right) as members:
        indexed = ["path_name_index" in f.schema_arrow.names for f in (groups, members)]
        if indexed[0] != indexed[1]:
            issues.add("incomplete_path_indices")
        check_indices = all(indexed)
        check_slots = "slot" in members.schema_arrow.names
        have_size = "declared_slots" in groups.schema_arrow.names
        optional = left_keys[5:] if labels is not None else left_keys[3:]
        for scope, ordinal, path, label, size, parent in value_rows(groups, left_keys, optional=optional):
            index = checked_index(scope, label, labels)
            key = index, uint(ordinal)
            require(key not in by_key, "duplicate checkpoint group ordinal")
            path = word(path)
            if (index, path) in seen:
                issues.add("duplicate_group")
            seen.add((index, path))
            by_key[key] = path, uint(size) if have_size else None, parent

        optional = right_keys[6:] if labels is not None else right_keys[5:]
        rows = value_rows(members, right_keys, optional=optional)
        for scope, ordinal, handle, crc, name, label, index, slot, kind in rows:
            key = checked_index(scope, label, labels), uint(ordinal)
            require(key in by_key, "orphan checkpoint declaration")
            path, size, parent = by_key[key]
            if check_indices and (not unsigned(parent) or not unsigned(index) or parent != index):
                issues.add("checkpoint_index_conflict")
            if paths is not None and path not in paths:
                continue
            if not check_slots:
                slot = handle
            try:
                item = member(path, size, name, handle, crc, kind, slot)
            except TypeError:
                # An unhashable value (for instance a nested slot) is still
                # handled by the same validation as a manifest declaration.
                item = _member(path, size, name, handle, crc, kind, slot, issues)
            fields[key].append(item)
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
