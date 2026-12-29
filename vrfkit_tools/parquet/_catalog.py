"""Narrow readers for the packaged declaration, overlay and valplay facts.

The source of the data is the versioned contract shipped in the wheel. All
table and overlay keys stay local to this snapshot, including release order.
"""
from __future__ import annotations

import re
import struct
from collections.abc import Mapping
from dataclasses import dataclass
from functools import cache
from importlib import resources
from types import MappingProxyType

from ..wire import InputError, is_u32
from ._io import loads
from .export_scan import SAMPLED_29

BUILDS = tuple(sorted(SAMPLED_29))


def require(value):
    if not value:
        raise InputError("invalid replay declaration contract")


def word(value):
    require(isinstance(value, str) and value and value.isprintable())
    return value


def number(value):
    require(is_u32(value))
    return value


def sequence(value):
    require(isinstance(value, list))
    return value


def _unique(values):
    items = tuple(values)
    require(items and len(items) == len(set(items)))
    return items


def _structure(data):
    require(isinstance(data, dict) and type(data.get("schema_version")) is int and data["schema_version"] == 1)
    require(tuple(sequence(data["builds"])) == BUILDS)
    for key in ("tables", "enums", "field_types", "routes"):
        require(sequence(data[key]))
    for key in ("overlay", "valplay", "browser_policy"):
        require(isinstance(data[key], dict) and data[key])
    require({"expansions", "component_aliases"} <= data.keys())
    for key in ("expansions", "component_aliases"):
        sequence(data[key])
    routes = set()
    for entry in data["routes"]:
        key = entry["branch"], entry["scope"], word(entry["name"])
        require(key[0] in BUILDS and key[1] in ("main", "checkpoint") and key not in routes)
        routes.add(key)
        require(type(entry["enabled"]) is bool)
        for kind in ("required", "watch"):
            for declaration in sequence(entry[kind]):
                word(declaration["group"])
                word(declaration["name"])
                require(number(declaration["handle"]) != 0xffffffff and number(declaration["crc"]))
                if "codes" in declaration:
                    _codes(declaration["codes"]["width"], declaration["codes"]["values"])


def _codes(width, codes):
    require(1 <= number(width) <= 8)
    values = [number(code) for code in sequence(codes)]
    require(values == sorted(set(values)) and all(v < 1 << width for v in values))
    return frozenset(values)


@dataclass(frozen=True, slots=True)
class Table:
    columns: tuple[str, ...]
    records: tuple[tuple[str, ...], ...]


def _tables(tables):
    result = {}
    for obj in tables:
        require(obj.keys() == {"path", "header", "rows", "sha256"})
        path = word(obj["path"])
        require(re.fullmatch(r"data/(?:client|reflection)/[a-z_]+\.tsv", path) and path not in result)
        require(re.fullmatch("[0-9a-f]{64}", word(obj["sha256"])))
        columns = _unique(map(word, sequence(obj["header"])))
        records = []
        for raw in sequence(obj["rows"]):
            row = tuple(map(word, sequence(raw)))
            require(len(row) == len(columns))
            if "coverage" in columns:
                mask = row[columns.index("coverage")]
                require(len(mask) == len(BUILDS) and set(mask) <= set("-BMC"))
            records.append(row)
        require(records)
        result[path] = Table(columns, tuple(records))
    return MappingProxyType(result)


@dataclass(frozen=True, slots=True)
class Enum:
    checksum: int
    name: str
    cpp_type: str
    width: int
    parent: int
    generated: bool
    nested: bool
    codes: frozenset[int]


def _enums(rows):
    from .property_ids import compatible_enum_checksum

    index = {}
    for item in rows:
        signature = Enum(number(item["crc"]), word(item["property"]), word(item["cpp_type"]),
                         item["width"], number(item["parent"]), item["generated"], item["nested"],
                         _codes(item["width"], item["codes"]))
        require(type(signature.generated) is bool and type(signature.nested) is bool)
        require(signature.checksum and signature.checksum not in index)
        if not signature.generated:
            require(compatible_enum_checksum(signature.name, signature.cpp_type, signature.width,
                                             signature.parent) == signature.checksum)
        index[signature.checksum] = signature
    return MappingProxyType(index)


def _overlay(data, types):
    def rows(name, keys, value):
        indexed = {}
        for row in sequence(data[name]):
            require(row.keys() == set(keys) | {value})
            identity = tuple(number(row[k]) if k in ("crc", "handle") else word(row[k]) for k in keys)
            key = identity[0] if len(keys) == 1 else identity
            entry = word(row[value])
            require(key not in indexed and (value != "field_type" or entry in types))
            indexed[key] = entry
        return MappingProxyType(indexed)

    entries = rows("entries", ("group", "name"), "field_type")
    handles = rows("handles", ("group", "handle"), "name")
    scoped = rows("scoped", ("name", "group", "crc"), "field_type")
    checksums = rows("checksums", ("crc",), "field_type")
    require(all((group, label) in entries for (group, _), label in handles.items()))
    aliases = {}
    groups = {key[0] for key in entries}
    for pair in sequence(data["group_aliases"]):
        key, label = map(word, sequence(pair))
        require(key != label and key not in aliases and label in groups)
        aliases[key] = label
    objects = _unique(map(word, sequence(data["engine_object_refs"])))
    return entries, handles, scoped, checksums, MappingProxyType(aliases), objects


@dataclass(frozen=True, slots=True)
class Catalog:
    tables: Mapping[str, Table]
    enums: Mapping[int, Enum]
    types: tuple[str, ...]
    overlay: tuple
    valplay: Mapping


def _vectors(data):
    from .bundle_packets import CLASS_NET_CACHE_SUFFIX, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME
    from .events import EVENT_LAYOUTS, TIME_TOLERANCE_MS, event_issue

    require(number(data["schema_version"]) == 2)
    require(data["class_net_cache_suffix"] == CLASS_NET_CACHE_SUFFIX)
    require(data["unresolved_class_net_cache_payload_field_name"] == UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME)
    require(data["event_payload_time_tolerance_ms"] == TIME_TOLERANCE_MS)
    checked = {}
    for vector in sequence(data["events"]):
        group = vector["group"]
        width, tag, name = EVENT_LAYOUTS[group]
        require(group not in checked and number(vector["word_count"]) == width)
        require(number(vector["payload_tag"]) == tag and vector["payload_name"] == name)
        time = number(vector["time_ms"])
        payload = bytes(number(v) for v in sequence(vector["payload"]))
        require(len(payload) >= 12 + 4 * width)
        projected = dict(group=group, time1=time, payload_size=len(payload), raw_payload=payload,
                         payload_tag=tag, payload_name=name, payload_seconds=struct.unpack("<f", payload[-4:])[0])
        for index in range(width):
            projected[f"word{index}"] = struct.unpack_from("<I", payload, (index + 1) * 4)[0]
        require(event_issue(projected, group) is None)
        checked[group] = payload
    require(checked.keys() == EVENT_LAYOUTS.keys())
    return MappingProxyType(dict(data, events=MappingProxyType(checked)))


def parse(raw: bytes | str) -> Catalog:
    try:
        data = loads(raw.decode("utf-8") if isinstance(raw, bytes) else raw)
        _structure(data)
        types = _unique(map(word, data["field_types"]))
        require({"Raw", "Skip"} <= set(types))
        return Catalog(_tables(data["tables"]), _enums(data["enums"]), types,
                       _overlay(data["overlay"], types), _vectors(data["valplay"]))
    except (KeyError, TypeError, AttributeError, ValueError, UnicodeError) as exc:
        raise InputError("inconsistent route snapshot") from exc


@cache
def load() -> Catalog:
    resource = resources.files("vrfkit_tools.contracts").joinpath("routes.v1.json")
    return parse(resource.read_bytes())
