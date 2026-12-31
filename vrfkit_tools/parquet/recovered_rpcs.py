"""Explicit envelopes for single, unresolved ClassNetCache calls.

The caller supplies a receiver-specific measured layout. A slot count can
corroborate the layout, but never introduces a new function or parameter.
"""
from __future__ import annotations

import math
import struct
from collections import defaultdict
from dataclasses import dataclass

from ..wire import ExactBits, WireError, check_typed_column, field_scope, is_u32, same_coordinates
from .inventory_slots import BUILDS
from .parameters import CACHE

UNRESOLVED = "__vrfkit_unresolved_class_net_cache_payload__"
SHOOTER = "/Script/ShooterGame."


@dataclass(frozen=True, slots=True)
class Function:
    name: str
    checksum: int
    receiver: str | None = None
    fields: tuple = ()
    nested: tuple = ()
    optional: tuple = ()

    @property
    def path(self):
        return self.receiver + ":" + self.name if self.receiver else None

    def handles(self):
        return tuple(slot for slot, _, _ in self.fields)


@dataclass(frozen=True, slots=True)
class Schema:
    build: str
    declarations: dict
    checkpoint_slots: dict

    @classmethod
    def read(cls, source, roster, paths):
        slots = defaultdict(set)
        if source.has("checkpoint_export_groups"):
            for _, item in source.records("checkpoint_export_groups", columns=("group_path", "declared_slots")):
                if item["group_path"] in paths:
                    slots[item["group_path"]].add(item["declared_slots"])
        return cls(roster.build, roster.declared, dict(slots))

    def require(self, path, slot, name, checksum):
        if self.declarations.get(path, {}).get(slot) != (name, checksum):
            raise WireError("declaration_mismatch")

    def check_slots(self, expected, *, reason="slot_count_conflict", required=False):
        for path, count in expected.items():
            actual = self.checkpoint_slots.get(path)
            if (required or actual is not None) and actual != {count}:
                raise WireError(reason)


def check_field(row, column, reason, *, expected=None):
    if not field_scope(row, None) or not same_coordinates(row, row) or not is_u32(row["bit_count"]):
        raise WireError(reason)
    check_typed_column(row, column, reason, expected=expected)


def members(bits):
    values = {}
    while encoded := bits.packed():
        slot = encoded - 1
        if len(values) >= 8 or values and slot <= next(reversed(values)):
            raise WireError("member_order")
        width = bits.packed()
        if not width:
            raise WireError("empty_member")
        values[slot] = bits.take(width)
    return values


def number(bits, fmt="f"):
    kind = struct.Struct("<" + fmt)
    result = kind.unpack(bits.take_bytes(kind.size * 8))
    if not all(map(math.isfinite, result)):
        raise WireError("nonfinite_number")
    return result[0] if len(result) == 1 else list(result)


def arguments(bits, fn, schema, value):
    if not fn.path:
        bits.finish()
        return []
    if bits.read(1):
        raise WireError("parameter_checksums")
    parts = members(bits)
    bits.finish()
    if tuple(parts) not in (fn.handles(), tuple(i for i in fn.handles() if i not in fn.optional)):
        raise WireError("parameter_handles")
    result = []
    for slot, name, crc in fn.fields:
        if slot not in parts:
            continue
        schema.require(fn.path, slot, name, crc)
        for nested in fn.nested:
            schema.require(fn.path, *nested)
        section = parts[slot]
        entry = dict(handle=slot, name=name, compatible_checksum=crc, bit_offset=section.pos,
                     bit_count=section.remaining(), value=value(name, section))
        section.finish()
        result.append(entry)
    return result


def call(row, schema, receiver, slots, functions, value):
    path = receiver + CACHE
    if schema.build not in BUILDS:
        raise WireError("unvalidated_build")
    schema.check_slots({path: slots})
    wire = ExactBits(row["raw_bits"], row["bit_count"])
    wire.check_padding("nonzero_padding")
    slot = wire.serialize_int(max(2, slots))
    if slot not in functions:
        raise WireError("unsupported_function")
    fn = functions[slot]
    schema.require(path, slot, fn.name, fn.checksum)
    width = wire.packed()
    if width != wire.remaining():
        raise WireError("call_length")
    return dict(declaration_group=path, slots=slots,
                slot_evidence="checkpoints" if path in schema.checkpoint_slots else "measured_build",
                function_handle=slot, function=fn.name, function_checksum=fn.checksum,
                body_bit_offset=wire.pos, body_bit_count=width, parameter_group=fn.path,
                parameters=arguments(wire, fn, schema, value))
