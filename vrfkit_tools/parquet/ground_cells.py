"""Replay-local GroundVolumeComponent schemas and exact FragmentInfo windows."""
from __future__ import annotations

from collections import Counter
from dataclasses import dataclass
import math
import struct

from ..wire import Bits, ExactBits, InputError, MAX_ELEMENTS, WireError, fastarray_header
from .replication_schema import (MemberMap, declaration_groups, declaration_members,
                                 selected_declarations)

COMPONENT = "/Script/DynamicVolume.GroundVolumeComponent"
CACHE = COMPONENT + "_ClassNetCache"
FRAGMENT = ("FragmentInfo", 2225407835)
ID = ("253", 1175316786)
STATUS = ("Status", 2380676387)
X, Y = ("X", 2123226522), ("Y", 2134384775)
ALIASES = {ID: "ID", X: "GridPos.X", Y: "GridPos.Y"}

# These are type contracts, indexed by the pair in the local replay. A nested
# array has its own set of permissible identities, even for a repeated name.
ARRAYS = {
    ("ConvexHullPoints", 3039966384): {("ConvexHullPoints", 2749781999): "3d"},
    ("ConvexHullCeilings", 3975907906): {("ConvexHullCeilings", 1547370894): "f"},
    ("ConvexHullTravelDistances", 1031017464): {("ConvexHullTravelDistances", 1566128181): "f"},
    ("ExteriorSegments", 3326329067): {("Begin", 3658211664): "B", ("End", 1988330146): "B"},
}
FIELDS = {
    ID: "i", X: "i", Y: "i", ("bIsActive", 518428974): "bool", STATUS: "3bit",
    ("TravelDistance", 956522941): "f", ("Ceiling", 1959526051): "f", ("Floor", 3454040167): "f",
    ("TJunctions", 1038854951): "opaque", **dict.fromkeys(ARRAYS, "array"),
}
KNOWN = frozenset(FIELDS).union(*ARRAYS.values())


@dataclass(frozen=True, slots=True)
class Schema:
    members: MemberMap
    cache: MemberMap
    slots: int | None
    error: str | None

    @classmethod
    def read(cls, source):
        tables = {COMPONENT: {}, CACHE: {}}
        widths, problems = set(), set()

        def merge(group, rows):
            for handle, name, checksum in rows:
                key = name, checksum
                if tables[group].setdefault(handle, key) != key:
                    problems.add("declaration_conflict")

        if "net_field_export_groups" in source.info:
            for group, fields in declaration_groups(source.info):
                if group in tables:
                    merge(group, declaration_members(fields))
        try:
            for _, group, slots, members in selected_declarations(source, tables, optional_ordinal=True):
                if group == CACHE:
                    widths.add(slots)
                merge(group, members)
        except InputError:
            problems.add("declaration_conflict")
        width = next(iter(widths)) if len(widths) == 1 else None
        problem = ("declaration_conflict" if problems else "cnc_slots_conflict" if len(widths) > 1
                   else "cnc_slots_undeclared" if width is None else None)
        return cls(tables[COMPONENT], tables[CACHE], width, problem)

    def describe(self):
        def entries(table):
            return {str(k): list(v) for k, v in sorted(table.items())}

        return dict(class_group=entries(self.members), cnc_group=entries(self.cache),
                    cnc_declared_slots=self.slots, schema_error=self.error,
                    resolved_names={key[0]: ALIASES[key] for key in self.members.values() if key in ALIASES})


def _number(bits, kind, counts):
    width = bits.remaining()
    if kind in ("bool", "3bit", "opaque"):
        if width != {"bool": 1, "3bit": 3, "opaque": 16}[kind]:
            raise WireError("member_width_mismatch")
        number = bits.read(width)
        if kind == "opaque":
            counts["untyped_members"] += 1
            counts["untyped_nonzero_members"] += bool(number)
            return dict(untyped_bits=width, value_hex=f"{number:x}")
        return bool(number) if kind == "bool" else number
    fmt = "<" + kind
    if 8 * struct.calcsize(fmt) != width:
        raise WireError("member_width_mismatch")
    values = struct.unpack(fmt, bits.take_bytes(width))
    if not all(map(math.isfinite, values)):
        raise WireError("nonfinite_value")
    return values[0] if len(values) == 1 else list(values)


def _sequence(bits, schema, allowed, counts):
    amount = bits.packed()
    if amount > MAX_ELEMENTS:
        raise WireError("array_count_bounds")
    sequence = []
    while token := bits.packed():
        if token > amount:
            raise WireError("array_index_bounds")
        if token != len(sequence) + 1:
            raise WireError("array_index_order")
        group = _members(bits, schema, allowed, counts)
        if len(group) != len(allowed):
            raise WireError("partial_element")
        sequence.append(next(iter(group.values())) if len(group) == 1
                        else {label: value for (label, _), value in group.items()})
    if len(sequence) != amount:
        raise WireError("partial_array")
    if bits.remaining():
        raise WireError("unconsumed_array")
    counts["array_elements"] += amount
    return sequence


def _members(bits, schema, allowed, counts):
    values = {}
    while token := bits.packed():
        key = schema.members.get(token - 1)
        if key is None:
            raise WireError("undeclared_member_handle")
        if key not in allowed:
            raise WireError("misplaced_member" if key in KNOWN else "unrecognized_member")
        if key in values:
            raise WireError("duplicate_member")
        payload = bits.take(bits.packed())
        kind = allowed[key]
        values[key] = (_sequence(payload, schema, ARRAYS[key], counts) if kind == "array"
                       else _number(payload, kind, counts))
        if payload.remaining():
            raise WireError("unconsumed_member")
    return values


def decode(raw: bytes, width: int, schema: Schema, *, canonical=False) -> tuple[list, list, Counter]:
    """Return evidence only after every entry and member consumed its full width."""
    if schema.error or schema.slots is None:
        raise WireError(schema.error or "cnc_slots_undeclared")
    if canonical:
        bits = ExactBits(raw, width)
        bits.check_padding()
    else:
        bits = Bits(raw, width)
    if not width:
        raise WireError("empty_window")
    entries, updates, counts = [], [], Counter()
    while bits.remaining():
        handle = bits.serialize_int(max(2, schema.slots))
        if handle not in schema.cache:
            raise WireError("undeclared_cnc_handle")
        if schema.cache[handle] != FRAGMENT:
            raise WireError("unrecognized_cnc_field")
        size = bits.packed()
        delta = bits.take(size)
        start = delta.pos
        current, base, removed, changes = fastarray_header(delta)
        keys = dict(array_replication_key=current, base_replication_key=base)
        for index in range(changes):
            identifier = delta.i32()
            data = _members(delta, schema, FIELDS, counts)
            updates.append(dict(keys, entry_index=len(entries), item_index=index, item_id=identifier,
                                fields={k[0]: v for k, v in data.items()}, identities=frozenset(data)))
        if delta.remaining():
            raise WireError("unconsumed_entry")
        entries.append(dict(keys, cnc_handle=handle, cnc_field=FRAGMENT[0], bit_offset=start,
                            bit_count=size, deleted_item_ids=removed, changed_items=changes))
    return entries, updates, counts
