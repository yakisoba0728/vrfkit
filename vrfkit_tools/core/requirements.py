"""Bind catalog requirements to one physical stream and one packet schema.

A declaration's kind in the catalog describes its role. Exported field_type
instead describes a decoded value. Only compare roles on typed catalog keys.
"""

from __future__ import annotations

import re
import zlib
from collections import defaultdict
from collections.abc import Iterable, Iterator, Mapping
from dataclasses import dataclass
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from .declarations import Group

FAMILIES = frozenset(("gun", "voice", "character_except_mage"))
_MAGE = "/Game/Characters/Mage/Mage_PC.Mage_PC_C_ClassNetCache"
_VOICE = "/Game/Characters/_Prototypes/SherryPrototypes/Paprika/AudPaprikaVOComponent.AudPaprikaVOComponent_C_ClassNetCache"


def receiver(family: str, path: str) -> bool:
    if family == "gun":
        return path.startswith("/Game/Equippables/Guns/") and path.endswith("_C") and ":" not in path
    if family == "voice":
        return path.endswith("_ClassNetCache") and (
            path.startswith("/Game/Audio/VOComponent/") or path == _VOICE
        )
    if family == "character_except_mage":
        asset, _, kind = path.rsplit("/", 1)[-1].partition(".")
        return (
            path != _MAGE
            and path.startswith("/Game/Characters/")
            and ":" not in path
            and asset.endswith("_PC")
            and kind == asset + "_C_ClassNetCache"
        )
    return False


@dataclass(frozen=True, slots=True, order=True)
class CodeDomain:
    """Scope-specific wire codes. An empty set permits only omission of the argument."""

    width: int
    values: tuple[int, ...]

    def accepts(self, code: int, *, bit_count: int) -> bool:
        return (
            type(code) is int and type(bit_count) is int and bit_count == self.width and code in self.values
        )


@dataclass(frozen=True, slots=True, order=True)
class Declaration:
    group: str
    name: str
    handle: int
    crc: int
    kind: str = ""
    alternative: int = 0
    spelling: tuple[str, int] | None = None
    family: str = ""
    codes: CodeDomain | None = None

    def accepts_name(self, name: str) -> bool:
        if self.spelling is None:
            return name == self.name
        prefix = self.name[:-1]
        if not name.startswith(prefix) or not re.fullmatch("[0-9a-fA-F]{32}", name[len(prefix) :]):
            return False
        cpp_type, direct = self.spelling
        units = (name.lower() + cpp_type.lower() + "\0").encode("utf-32-le")
        return zlib.crc32(units) == direct

    def accepts_group(self, path: str) -> bool:
        return receiver(self.family, path) if self.family else self.group == path

    def matches(self, key: Declaration, *, exported: bool = False) -> bool:
        return (
            (self.handle == key.handle or self.handle == -1)
            and self.crc == key.crc
            and (exported or self.kind.lower() == key.kind.lower())
            and self.accepts_group(key.group)
            and self.accepts_name(key.name)
        )


@dataclass(frozen=True, slots=True)
class GroupRule:
    path: str
    slots: int | None
    holes: tuple[int, ...]

    def matches(self, group: Group) -> bool:
        slots = group.size
        return (
            group.path == self.path
            and slots is not None
            and self.slots in (None, slots)
            and all(handle < slots for handle in self.holes)
            and not any(field.handle in self.holes for field in group.fields)
        )


@dataclass(frozen=True, slots=True)
class Binding:
    """One complete choice, keeping the receiver and actual generated spellings."""

    alternative: int
    fields: tuple[Declaration, ...]

    def proves(self, requirements: tuple[Declaration, ...]) -> bool:
        if len(self.fields) != len(requirements):
            return False
        owners: dict[str, str] = {}
        for rule, actual in zip(requirements, self.fields, strict=True):
            if not rule.matches(actual, exported=True):
                return False
            if rule.family and owners.setdefault(rule.family, actual.group) != actual.group:
                return False
        return True


class Schema:
    """Slot lookups and receiver candidates local to a single snapshot."""

    def __init__(self, groups: Mapping[str, Group]) -> None:
        self.groups = groups
        self.slots = {(path, field.handle): field for path, group in groups.items() for field in group.fields}
        self.owners = {
            family: tuple(sorted(path for path in groups if receiver(family, path))) for family in FAMILIES
        }

    def lookup(self, path: str, rule: Declaration) -> Declaration | None:
        if rule.handle == -1 and path in self.groups:
            return next((f for f in self.groups[path].fields if rule.matches(f, exported=True)), None)
        key = self.slots.get((path, rule.handle))
        return key if key is not None and rule.matches(key, exported=True) else None

    def bind(self, alternative: int, requirements: tuple[Declaration, ...]) -> Binding | None:
        by_family: defaultdict[str, list[Declaration]] = defaultdict(list)
        for rule in requirements:
            if rule.family:
                by_family[rule.family].append(rule)
        selected: dict[str, str] = {}
        for family, candidates in by_family.items():
            for path in self.owners[family]:
                if all(self.lookup(path, rule) is not None for rule in candidates):
                    selected[family] = path
                    break
            else:
                return None
        bound = []
        for rule in requirements:
            actual = self.lookup(selected.get(rule.family, rule.group), rule)
            if actual is None:
                return None
            bound.append(actual)
        return Binding(alternative, tuple(bound))


@dataclass(frozen=True, slots=True)
class Route:
    enabled: bool
    profile: str
    required: tuple[Declaration, ...] = ()
    watch: tuple[str, ...] = ()
    watched_fields: tuple[Declaration, ...] = ()
    groups: tuple[GroupRule, ...] = ()

    def choices(self) -> Iterator[tuple[int, tuple[Declaration, ...]]]:
        choices = {rule.alternative for rule in self.required if rule.alternative}
        if choices:
            for index in sorted(choices):
                yield index, tuple(rule for rule in self.required if rule.alternative in (0, index))
        elif self.required:
            yield 0, self.required

    def bindings(self, schema: Schema) -> Iterator[Binding]:
        if not self.enabled or not all(
            rule.path in schema.groups and rule.matches(schema.groups[rule.path]) for rule in self.groups
        ):
            return
        for alternative, subset in self.choices():
            match = schema.bind(alternative, subset)
            if match is not None:
                yield match


class Targets:
    """Track relevant changes even if the field no longer binds to its slot."""

    def __init__(self, routes: Iterable[Route], paths: set[str]) -> None:
        self.owners: set[str] = set()
        self.watched: set[str] = set()
        self.names: set[tuple[str, str]] = set()
        generated: defaultdict[str, set[str]] = defaultdict(set)
        for route in routes:
            self.owners.update(rule.path for rule in route.groups)
            self.watched.update(route.watch)
            for field in (*route.required, *route.watched_fields):
                for path in self.paths(field, paths):
                    if field in route.watched_fields:
                        self.watched.add(path)
                    elif field.spelling:
                        generated[path].add(field.name[:-1])
                    else:
                        self.names.add((path, field.name))
                    self.owners.add(path)
        self.owners.update(self.watched)
        self.generated = {path: tuple(prefixes) for path, prefixes in generated.items()}

    @staticmethod
    def paths(field: Declaration, paths: set[str]) -> Iterable[str]:
        return (path for path in paths if field.accepts_group(path)) if field.family else (field.group,)

    def required(self, group: str, name: str) -> bool:
        return (group, name) in self.names or (group in self.generated and name.startswith(self.generated[group]))

    def covers(self, group: str, name: str) -> bool:
        return group in self.owners and (group in self.watched or self.required(group, name))
