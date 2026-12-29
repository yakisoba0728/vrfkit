"""Packet-local GroundVolumeComponent fragments, including status-only changes.

Pass live replication_schema.Declarations with explicit slot counts and the
current stream's {NetGUID: (path, outer)} registrations. Never derive the
ClassNetCache width from a manifest's highest populated slot.
"""
from __future__ import annotations

from dataclasses import dataclass
from functools import cache
from typing import NamedTuple

from checksum_model import repeated_array_element
from export_scan import is_u32
from reflection_enums import FRAGMENT
from reflection_schema import declares, group_fields, measured, owned, rows
from reflection_values import read, window
from wire_bits import MAX_ELEMENTS, VALUE_COLUMNS, WireError, fastarray_header

CLASS = "/Script/DynamicVolume.GroundVolumeComponent"
CACHE = CLASS + "_ClassNetCache"
UNRESOLVED = "__vrfkit_unresolved_class_net_cache_payload__"
TAIL = "__vrfkit_unparsed_rep_layout_tail__"
_SOURCES = {UNRESOLVED: 2**32 - 1, TAIL: 0}
_OBJECT = {CLASS: "GroundVolume", "PatchVolume": "PatchVolume"}
_ROOT = ("FragmentInfo", 2225407835)
_TYPES = {
    "Id": ("id", "i32"), "Active": ("active", "flag"), "Status": ("status", "code3"),
    "X": ("grid_x", "i32"), "Y": ("grid_y", "i32"), "TravelDistance": ("travel_distance", "f32"),
    "Ceiling": ("ceiling", "f32"), "Floor": ("floor", "f32"),
}
_ARRAYS = {
    "Segments": ("segments", (("Begin", "code8"), ("End", "code8"))),
    "Points": ("points", (("Point", "vector"),)),
    "Ceilings": ("ceilings", (("PointCeiling", "f32"),)),
    "Distances": ("distances", (("PointDistance", "f32"),)),
}
_REPEATED = {"Point": "FVector", "PointCeiling": "float", "PointDistance": "float"}


@dataclass(frozen=True)
class Fragment:
    replication_id: int
    id: int | None = None
    active: bool | None = None
    status: int | None = None
    segments: tuple | None = None
    points: tuple | None = None
    ceilings: tuple | None = None
    distances: tuple | None = None
    junctions_cleared: bool = False
    grid_x: int | None = None
    grid_y: int | None = None
    travel_distance: float | None = None
    ceiling: float | None = None
    floor: float | None = None


def fragment_status(fragment):
    """Numeric status descriptor and code, or None for sparse omissions."""
    return (FRAGMENT, fragment.status) if fragment.status is not None else None


class Header(NamedTuple):
    array_replication_key: int
    base_replication_key: int
    num_deletes: int
    num_changed: int


class GroundEntry(NamedTuple):
    bit_offset: int
    bit_count: int
    header: Header
    deleted: tuple[int, ...]
    changes: tuple[Fragment, ...]


@cache
def _facts():
    return {(int(s), int(h)): (name, int(crc), label, mask)
            for s, h, name, crc, label, mask in rows("ground")}


@cache
def _sources():
    return tuple((g, int(h), int(s), mask) for g, h, s, mask in rows("ground_sources"))


def _resolver(build, saved, declarations, path, handle):
    slots = next((s for g, h, s, mask in _sources()
                  if g == path and h == handle and measured(mask, build, saved)), None)
    if slots is None:
        raise WireError("ground_scope")
    fields = group_fields(declarations, CLASS, slots, True)
    cnc = group_fields(declarations, CACHE, 2, True)
    if fields is None or cnc is None or not declares(cnc, 0, *_ROOT):
        raise WireError("ground_declaration")

    def resolve(h):
        spec = _facts().get((slots, h))
        if spec is None:
            raise WireError("ground_handle")
        name, crc, label, mask = spec
        if not measured(mask, build, saved) or not declares(fields, h, name, crc):
            raise WireError("ground_member")
        if label == "Status" and FRAGMENT.classify(name, crc) != "accepted":
            raise WireError("ground_status_declaration")
        if label in _REPEATED and repeated_array_element(fields, h - 1, _REPEATED[label]) is None:
            raise WireError("ground_element")
        return label

    return resolve


def _dense(bits, parent, children, resolve, budget):
    count = bits.packed()
    if count > min(MAX_ELEMENTS, budget[0]):
        raise WireError("ground_array_count")
    budget[0] -= count
    array = []
    for _ in bits.array_indices(count):
        parts = []
        for offset, (expected, kind) in enumerate(children, 1):
            h = bits.packed() - 1
            if h != parent + offset or resolve(h) != expected:
                raise WireError("ground_child")
            parts.append(read(kind, bits.take(bits.packed())))
        if bits.packed():
            raise WireError("ground_child_end")
        array.append(parts[0] if len(parts) == 1 else tuple(parts))
    return tuple(array)


def _fragment(bits, item_id, resolve, budget):
    values = {}
    previous = -1
    while encoded := bits.packed():
        h = encoded - 1
        if h <= previous:
            raise WireError("ground_order")
        previous = h
        label = resolve(h)
        field = bits.take(bits.packed())
        if label in _TYPES:
            target, kind = _TYPES[label]
            value = read(kind, field)
            if label == "Status" and value > 3:
                raise WireError("ground_status")
        elif label in _ARRAYS:
            target, children = _ARRAYS[label]
            value = _dense(field, h, children, resolve, budget)
        elif label == "Junctions":
            if field.packed() or field.packed():
                raise WireError("ground_junctions")
            target, value = "junctions_cleared", True
        else:
            raise WireError("ground_misplaced_member")
        field.finish()
        if target in values:
            raise WireError("ground_duplicate")
        values[target] = value
    if not values:
        raise WireError("ground_empty_change")
    return Fragment(item_id, **values)


def _decode(bits, resolve):
    entries = []
    budget = [65536]
    while bits.remaining():
        if bits.serialize_int(2):
            raise WireError("ground_cnc_handle")
        width = bits.packed()
        offset = bits.pos
        body = bits.take(width)
        key, base, deleted, count = fastarray_header(body, max_items=budget[0])
        budget[0] -= 1 + len(deleted) + count
        seen = set(deleted)
        if budget[0] < 0 or len(seen) != len(deleted):
            raise WireError("ground_ids")
        changes = []
        for _ in range(count):
            item_id = body.i32()
            if item_id in seen:
                raise WireError("ground_duplicate_id")
            seen.add(item_id)
            changes.append(_fragment(body, item_id, resolve, budget))
        body.finish()
        header = Header(key, base, len(deleted), count)
        entries.append(GroundEntry(offset, width, header, tuple(deleted), tuple(changes)))
    if not entries:
        raise WireError("ground_empty")
    return tuple(entries)


def ground_volume(row, build, declarations, registry, *, saved):
    """One complete retained window, None outside the route, WireError on drift."""
    path = row["group_path"]
    handle = _SOURCES.get(row["field_name"])
    if path not in _OBJECT or handle is None:
        return None
    resolver = _resolver(build, saved, declarations, path, handle)
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    if (not owned(row, True) or (actor | obj) & 1
            or registry.get(obj) != (_OBJECT[path], actor)
            or not is_u32(row["handle"]) or row["handle"] != handle
            or row["compatible_checksum"] is not None
            or any(row[key] is not None for key in VALUE_COLUMNS)):
        raise WireError("ground_source")
    return _decode(window(row["raw_bits"], row["bit_count"]), resolver)


def ground_volumes(records, build, declarations, registry, *, saved):
    """Yield accepted (row ordinal, entries) pairs in source order."""
    for i, row in enumerate(records):
        result = ground_volume(row, build, declarations, registry, saved=saved)
        if result is not None:
            yield i, result
