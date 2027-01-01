"""Validated views of the versioned route catalog owned by vrf-decode.

No checkout, source parsing or optional dependencies are needed. Tests and
private audits can supply a snapshot without mutating global package state.
"""

from __future__ import annotations

import math
import re
import struct
from collections.abc import Mapping
from dataclasses import dataclass, field
from functools import lru_cache
from importlib import resources
from pathlib import Path, PurePosixPath
from types import MappingProxyType
from typing import Any

from .builds import SHARED_BRANCHES
from .errors import InvalidInput, require
from .json_io import PathArg, strict_json_loads
from .privacy import unsigned
from .requirements import FAMILIES, CodeDomain, Declaration, GroupRule, Route

__all__ = [
    "Catalog",
    "CatalogUnavailable",
    "CodeDomain",
    "Declaration",
    "EnumSpec",
    "GroupRule",
    "Route",
    "load_catalog",
    "validate_catalog",
]


# The v1 scoped keys carry no slot. Only this early Bomb player-state
# byte needs the additional handle guard used by the Rust resolver.
_BOMB_PLAYER_BYTE = ("B", "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C", 2260609057)


class CatalogUnavailable(InvalidInput):
    public_message = "route catalog is not installed"


@dataclass(frozen=True, slots=True)
class EnumSpec:
    property: str
    cpp_type: str
    parent: int
    width: int
    generated: bool
    nested: bool
    observed: frozenset[int]


@dataclass(frozen=True, slots=True)
class Catalog:
    builds: tuple[str, ...]
    enums: Mapping[int, EnumSpec]
    field_types: tuple[str, ...]
    routes: Mapping[tuple[str, str, str], Route]
    entries: Mapping[tuple[str, str], str]
    handles: Mapping[tuple[str, int], str]
    scoped: Mapping[tuple[str, str, int], str]
    checksums: Mapping[int, str]
    aliases: Mapping[str, str]
    engine_refs: frozenset[str]
    snapshot: Mapping[str, Any]

    _report_keys: Mapping[tuple[str, str], str] = field(init=False, repr=False, compare=False)
    _streams: Mapping[tuple[str, str], frozenset[str]] = field(init=False, repr=False, compare=False)

    def __post_init__(self) -> None:
        # Identical profiles can share the original patch-report key. A different
        # main and checkpoint decision needs two stable keys across every build.
        separate = set()
        owners: dict[str, str] = {}
        for (branch, scope, name), route in self.routes.items():
            other = "checkpoint" if scope == "main" else "main"
            alternate = self.routes.get((branch, other, name))
            if alternate is not None and alternate != route:
                separate.add(name)
        keys = {}
        streams: dict[tuple[str, str], set[str]] = {}
        for branch, scope, name in self.routes:
            key = name + "_" + scope if name in separate else name
            require(owners.setdefault(key, name) == name, "ambiguous route report key")
            keys[scope, name] = key
            streams.setdefault((branch, key), set()).add(scope)
        object.__setattr__(self, "_report_keys", MappingProxyType(keys))
        object.__setattr__(self, "_streams", MappingProxyType({k: frozenset(v) for k, v in streams.items()}))

    def report_scopes(self, branch: str, key: str) -> frozenset[str]:
        return self._streams.get((branch, key), frozenset())

    def profiles(self, branch: str, *, scope: str = "main", report: bool = False) -> dict[str, Route]:
        require(scope in ("main", "checkpoint"), "unknown route scope")
        return {
            (self._report_keys[scope, name] if report else name): route
            for (build, stream, name), route in self.routes.items()
            if build == branch and stream == scope
        }

    @property
    def report_names(self) -> frozenset[str]:
        return frozenset(self._report_keys.values())

    def resolve(
        self, group: str, name: str | None, handle: int | None, checksum: int | None
    ) -> tuple[str | None, str | None]:
        """Match Rust overlay precedence, including refusal of conflicting real names."""
        require(isinstance(group, str) and (name is None or isinstance(name, str)))
        require((handle is None or unsigned(handle)) and (checksum is None or unsigned(checksum)))
        for prefix, key in (("", group), ("alias ", self.aliases.get(group))):
            if key is None:
                continue
            if name is not None:
                for probe, label in ((name, "name"), ("b" + name, "b-prefix")):
                    if (key, probe) in self.entries:
                        return self.entries[key, probe], prefix + label
            if handle is not None:
                expected = self.handles.get((key, handle))
                if expected is not None and (
                    name is None or name == expected or name.isascii() and name.isdigit()
                ):
                    return self.entries[key, expected], prefix + "handle"
        if name is not None:
            key = name, group, checksum
            if checksum is not None and key in self.scoped and (key != _BOMB_PLAYER_BYTE or handle == 59):
                return self.scoped[key], "scoped"
            if name in self.engine_refs:
                return "ObjectNetGuid", "engine reference"
            if checksum is not None and checksum in self.checksums:
                return self.checksums[checksum], "checksum table"
        return None, None


def _freeze(value):
    if value is None or type(value) in (str, bool, int):
        return value
    if isinstance(value, Mapping):
        require(all(type(k) is str for k in value))
        return MappingProxyType({k: _freeze(v) for k, v in value.items()})
    if isinstance(value, list):
        return tuple(map(_freeze, value))
    require(type(value) is float and math.isfinite(value))
    return value


def _word(value: Any) -> str:
    require(isinstance(value, str) and value.strip() and not re.search(r"[\x00-\x1f\ud800-\udfff]", value))
    return value


def _list(value: Any) -> list:
    require(isinstance(value, list), "catalog array expected")
    return value


def _unique(values) -> tuple:
    items = tuple(values)
    require(len(items) == len(set(items)), "duplicate catalog key")
    return items


def _uint(value: Any) -> int:
    require(unsigned(value), "invalid catalog integer")
    return value


def _bool(value: Any) -> bool:
    require(type(value) is bool)
    return value


def _add(table: dict, key: Any, value: Any) -> None:
    require(key not in table, "duplicate catalog key")
    table[key] = value


def _code_domain(data: Mapping) -> CodeDomain:
    require(data.keys() == {"width", "values"})
    width = _uint(data["width"])
    require(1 <= width <= 8, "invalid code width")
    values = _unique(_uint(value) for value in _list(data["values"]))
    require(
        values == tuple(sorted(values)) and all(value < 1 << width for value in values), "invalid route codes"
    )
    return CodeDomain(width, values)


def _declaration(row: dict) -> Declaration:
    require(
        set(row).difference(("alternative", "spelling", "codes", "family"))
        == {"group", "name", "handle", "crc", "kind"}
    )
    kind = row["kind"]
    require(
        isinstance(kind, str) and kind.lower() in ("", "property", "function", "parameter", "member"),
        "unknown declaration kind",
    )
    handle, crc = _uint(row["handle"]), _uint(row["crc"])
    require(handle != 0xFFFFFFFF and crc != 0, "invalid declaration key")
    alternative = _uint(row.get("alternative", 0))
    require(alternative < 256, "invalid alternative")
    group, family = _word(row["group"]), row.get("family", "")
    if "family" in row:
        require(family in FAMILIES and group == "@" + family, "unknown receiver")
    else:
        require(not group.startswith("@"), "unresolved receiver")
    codes = _code_domain(row["codes"]) if "codes" in row else None
    name, spelling = _word(row["name"]), row.get("spelling")
    require(
        group.isascii() and group.isprintable() and name.isascii() and name.isprintable(),
        "invalid declaration text",
    )
    require(name.endswith("*") == (spelling is not None), "missing generated name rule")
    signature = None
    if spelling is not None:
        if isinstance(spelling, Mapping):
            require(set(spelling) == {"cpp_type", "crc"})
            spelling = [spelling["cpp_type"], spelling["crc"]]
        require(len(_list(spelling)) == 2)
        signature = _word(spelling[0]), _uint(spelling[1])
        require(name.isascii() and len(name) > 1 and signature[0].isascii(), "invalid generated name")
    return Declaration(group, name, handle, crc, kind, alternative, signature, family, codes)


def _group_rule(row: dict) -> GroupRule:
    require(set(row).difference(("group", "path")) == {"slots", "holes"})
    path = _word(_column(row, "group", "path"))
    require(not path.startswith("@"), "unresolved group constraint")
    slots = None if row["slots"] is None else _uint(row["slots"])
    holes = _unique(_uint(h) for h in _list(row["holes"]))
    require(slots is not None or holes, "empty group rule")
    require(
        holes == tuple(sorted(holes)) and all(h < (0xFFFFFFFF if slots is None else slots) for h in holes),
        "invalid reserved handle",
    )
    return GroupRule(path, slots, holes)


def _validate_keys(fields: tuple[Declaration, ...], groups: tuple[GroupRule, ...]) -> None:
    rules = {rule.path: rule for rule in groups}
    require(len(rules) == len(groups), "duplicate group rule")
    seen: dict[tuple[str, str, int], set[int]] = {}
    for item in fields:
        choices = seen.setdefault((item.family, item.group, item.handle), set())
        require(
            not choices or item.alternative and 0 not in choices and item.alternative not in choices,
            "duplicate declaration slot",
        )
        choices.add(item.alternative)
        if not item.family and (rule := rules.get(item.group)) is not None:
            require(
                (rule.slots is None or item.handle < rule.slots) and item.handle not in rule.holes,
                "declaration in a reserved or out-of-range slot",
            )


def _routes(rows: list, builds: tuple) -> dict:
    # Most builds repeat the same small scalar declarations. Cache within a
    # snapshot only. Every value is a separate argument so True, 1 and 1.0
    # cannot share an entry, and nested domains keep the full validation path.
    @lru_cache(maxsize=2048, typed=True)
    def scalar(keys, *values):
        return _declaration(dict(zip(keys, values, strict=True)))

    def declaration(row):
        if type(row) is dict and "codes" not in row and "spelling" not in row:
            try:
                return scalar(tuple(row), *row.values())
            except TypeError:
                # Malformed unhashable values still need normal schema errors.
                pass
        return _declaration(row)

    routes: dict[tuple[str, str, str], Route] = {}
    for row in rows:
        branch, scope = row["branch"], row["scope"]
        require(branch in builds and scope in ("main", "checkpoint", "both"), "unknown build or scope")
        required = _unique(declaration(item) for item in _list(row["required"]))
        groups = tuple(_group_rule(item) for item in _list(row.get("groups", [])))
        watched = _list(row["watch"])
        watch_fields: tuple[Declaration, ...] = ()
        if watched and isinstance(watched[0], Mapping):
            watch_fields = _unique(declaration(item) for item in watched)
            watch = tuple(dict.fromkeys(item.group for item in watch_fields if not item.family))
        else:
            watch = _unique(_word(item) for item in watched)
        _validate_keys((*required, *watch_fields), groups)
        choices = {item.alternative for item in required} | {0}
        require(all(item.alternative in choices for item in watch_fields), "unknown watch alternative")
        route = Route(_bool(row["enabled"]), _word(row["profile"]), required, watch, watch_fields, groups)
        for stream in ("main", "checkpoint") if scope == "both" else (scope,):
            _add(routes, (branch, stream, _word(row["name"])), route)
    return routes


def _enums(rows: list) -> dict:
    enums: dict[int, EnumSpec] = {}
    for row in rows:
        width = _uint(row["width"])
        require(1 <= width <= 8, "invalid enum width")
        codes = _unique(_uint(value) for value in _list(_column(row, "observed", "codes")))
        require(codes and max(codes) < 1 << width, "enum code exceeds width")
        spec = EnumSpec(
            _word(row["property"]),
            _word(row["cpp_type"]),
            _uint(row["parent"]),
            width,
            _bool(row["generated"]),
            _bool(row["nested"]),
            frozenset(codes),
        )
        require(_uint(row["crc"]) > 0, "invalid enum reference")
        _add(enums, row["crc"], spec)
    return enums


def _column(row: Mapping, *names: str) -> Any:
    keys = row.keys() & set(names)
    require(len(keys) == 1, "missing or ambiguous catalog reference")
    return row[next(iter(keys))]


def _overlay(data: Mapping, types: tuple) -> dict:
    entries: dict[tuple[str, str], str] = {}
    handles: dict[tuple[str, int], str] = {}
    scoped: dict[tuple[str, str, int], str] = {}
    checksums: dict[int, str] = {}
    aliases: dict[str, str] = {}

    def kind(row: Mapping) -> str:
        value = _word(_column(row, "kind", "field_type"))
        require(value in types, "unknown field type")
        return value

    def identity(row: Mapping) -> tuple[str, str]:
        return _word(_column(row, "group", "group_path")), _word(_column(row, "name", "field_name"))

    for row in _list(data["entries"]):
        _add(entries, identity(row), kind(row))
    for row in _list(data["handles"]):
        group, name = identity(row)
        require((group, name) in entries, "dangling overlay handle")
        _add(handles, (group, _uint(row["handle"])), name)
    for row in _list(data["scoped"]):
        group, name = identity(row)
        key = (name, group, _uint(_column(row, "crc", "compatible_checksum")))
        _add(scoped, key, kind(row))
    for row in _list(data["checksums"]):
        if isinstance(row, list):
            require(len(row) == 2)
            row = {"crc": row[0], "field_type": row[1]}
        _add(checksums, _uint(_column(row, "crc", "compatible_checksum")), kind(row))
    groups = {group for group, _ in entries}
    for row in _list(data["group_aliases"]):
        if isinstance(row, list):
            require(len(row) == 2)
            row = {"alias": row[0], "canonical": row[1]}
        group = _word(_column(row, "group", "from", "alias"))
        target = _word(_column(row, "target", "to", "canonical"))
        require(target in groups and group != target, "invalid overlay alias")
        _add(aliases, group, target)
    refs = _unique(_word(name) for name in _list(data["engine_object_refs"]))
    require(not refs or "ObjectNetGuid" in types, "missing engine reference type")
    return {
        "entries": MappingProxyType(entries),
        "handles": MappingProxyType(handles),
        "scoped": MappingProxyType(scoped),
        "checksums": MappingProxyType(checksums),
        "aliases": MappingProxyType(aliases),
        "engine_refs": frozenset(refs),
    }


def _tables(rows: list) -> None:
    _unique(_word(row["path"]) for row in rows)
    for row in rows:
        path = PurePosixPath(row["path"])
        require(
            path.parts
            and not path.is_absolute()
            and ".." not in path.parts
            and "\\" not in row["path"]
            and ":" not in row["path"]
            and str(path) == row["path"]
        )
        require(path.suffix == ".tsv" and path.name != "dormant.tsv", "invalid runtime table")
        digest = _word(row.get("sha256", row.get("hash")))
        require(re.fullmatch("[0-9a-f]{64}", digest))
        header = row["header"]
        if isinstance(header, str):
            header = header.split("\t")
        require(_unique(_word(key) for key in _list(header)))
        if isinstance(row["rows"], list):
            for values in row["rows"]:
                if isinstance(values, str):
                    values = values.split("\t")
                if isinstance(values, list):
                    require(
                        len(header) == len(values) and all(type(v) is str for v in values),
                        "wrong table row width or cell type",
                    )
                else:
                    require(isinstance(values, dict) and values.keys() == set(header), "wrong table columns")
        else:
            _uint(row["rows"])


def _check_domains(routes: Mapping, enums: Mapping[int, EnumSpec]) -> None:
    for route in routes.values():
        for rule in (*route.required, *route.watched_fields):
            domain, enum = rule.codes, enums.get(rule.crc)
            if domain is not None and enum is not None:
                require(
                    domain.width == enum.width and enum.observed.issuperset(domain.values),
                    "inconsistent route code domain",
                )


def _check_browser(data: Mapping, builds: tuple) -> None:
    # Original v1 snapshots contain just the measured columns. Extended
    # policies append every registered regional name for those columns.
    shared = tuple(name for name in sorted(SHARED_BRANCHES)
                   if name.replace("china-", "") in builds and name not in builds)
    require(tuple(_list(data["builds"])) in (builds, builds + shared), "inconsistent browser builds")
    require(all(_uint(data[k]) == 1 for k in ("abi", "bundleVersion", "schema")))
    require(data["redacted"] is True and 0 <= _uint(data["sampleHz"]) <= 1000)
    for key in (
        "agents",
        "armor",
        "eventKinds",
        "hitRegions",
        "layerStatuses",
        "weapons",
        "teams",
        "results",
    ):
        _unique(_word(s) for s in _list(data[key]))
    for names in data["keys"].values():
        _unique(_word(s) for s in _list(names))
    maps = _list(data["maps"])
    _unique(_word(level["name"]) for level in maps)
    _unique(_word(level["url"]) for level in maps if "url" in level)
    require(all("url" in level or level["name"] == "Unknown map" for level in maps))
    for limit in data["limits"].values():
        require(_uint(limit) > 0)


def _check_vectors(data: Mapping) -> None:
    require(_uint(data["schema_version"]) == 2)
    _word(data["class_net_cache_suffix"])
    _word(data["unresolved_class_net_cache_payload_field_name"])
    tolerance = data["event_payload_time_tolerance_ms"]
    require(type(tolerance) in (float, int) and 0 <= tolerance < math.inf)
    events = _list(data["events"])
    _unique(_word(row["group"]) for row in events)
    _unique(_uint(row["payload_tag"]) for row in events)
    for row in events:
        name = _word(row["payload_name"]).encode("ascii") + b"\0"
        payload = bytes(_uint(value) for value in _list(row["payload"]))
        end = 4 * (1 + _uint(row["word_count"]))
        require(
            len(payload) == end + 8 + len(name)
            and int.from_bytes(payload[:4], "little") == row["payload_tag"]
        )
        require(
            int.from_bytes(payload[end : end + 4], "little") == len(name) and payload[end + 4 : -4] == name
        )
        require(
            abs(struct.unpack_from("<f", payload, len(payload) - 4)[0] * 1000 - _uint(row["time_ms"]))
            <= tolerance
        )


def _check_extensions(data: Mapping, builds: tuple, routes: Mapping) -> None:
    # Minimal fixtures can omit the four companion sections as a unit. A
    # generated contract must describe every release in both physical scopes.
    extras = {"browser_policy", "component_aliases", "expansions", "valplay"}
    if not data.keys() & extras:
        return
    require(extras <= data.keys(), "missing companion section")
    route_names = {key[2] for key in routes}
    require(
        route_names and len(routes) == len(data["routes"]) == 2 * len(builds) * len(route_names),
        "incomplete route matrix",
    )
    for row in data["routes"]:
        require(row["scope"] in ("main", "checkpoint") and "groups" in row)
        if not row["enabled"]:
            require(not (row["required"] or row["watch"] or row["groups"]))
        for rule in (*row["required"], *row["watch"]):
            require(rule["kind"] in ("property", "member", "parameter", "function") and "alternative" in rule)
    for section in ("component_aliases", "expansions"):
        seen = set()
        for item in _list(data[section]):
            scopes = _list(item["coverage"])
            require(
                len(scopes) == len(builds) and all(_uint(mask) <= 3 for mask in scopes),
                "inconsistent coverage mask",
            )
            owner = item["group"]
            if owner is not None or section == "component_aliases":
                _word(owner)
            key: tuple = (owner, _word(item["name"]), _uint(item["crc"]))
            require(key[2] and item["kind"] in ("property", "member", "function", "parameter"))
            if section == "component_aliases":
                key += (_word(item["instance"]), _word(item["component"]), _uint(item["handle"]))
                _bool(item["placed"])
                _bool(item["declared"])
            else:
                _word(item["label"])
                _bool(item["exact_members"])
            require(key not in seen, "duplicate catalog key")
            seen.add(key)
    _check_browser(data["browser_policy"], builds)
    _check_vectors(data["valplay"])


def validate_catalog(snapshot: Mapping[str, Any]) -> Catalog:
    try:
        require(isinstance(snapshot, Mapping))
        require(
            type(snapshot["schema_version"]) is int and snapshot["schema_version"] == 1,
            "unsupported catalog revision",
        )
        builds = _unique(_word(build) for build in _list(snapshot["builds"]))
        require(builds, "missing build catalog")
        _tables(_list(snapshot["tables"]))
        types = _unique(_word(kind) for kind in _list(snapshot["field_types"]))
        require(types, "missing field types")
        enums = _enums(_list(snapshot["enums"]))
        routes = _routes(_list(snapshot["routes"]), builds)
        _check_domains(routes, enums)
        _check_extensions(snapshot, builds, routes)
        return Catalog(
            builds=builds,
            enums=MappingProxyType(enums),
            field_types=types,
            routes=MappingProxyType(routes),
            snapshot=_freeze(snapshot),
            **_overlay(snapshot["overlay"], types),
        )
    except InvalidInput:
        raise
    except (AttributeError, KeyError, TypeError, IndexError, RecursionError, ValueError, OverflowError):
        raise InvalidInput("malformed catalog snapshot") from None


def load_catalog(source: PathArg | Mapping[str, Any] | bytes | None = None) -> Catalog:
    if isinstance(source, Mapping):
        return validate_catalog(source)
    try:
        if source is None:
            data = resources.files("vrfkit_tools.contracts").joinpath("routes.v1.json").read_bytes()
        else:
            data = source if isinstance(source, bytes) else Path(source).read_bytes()
    except (FileNotFoundError, ModuleNotFoundError):
        raise CatalogUnavailable from None
    except OSError:
        raise InvalidInput("unreadable route catalog") from None
    return validate_catalog(strict_json_loads(data))
