"""Strict ActiveGameplayEffects FastArray decoder for the measured schema.

The caller supplies the declaration for the same stream and chooses whether
the window includes a ClassNetCache header from the source row. See
docs/GAS_AND_PATCHVOLUME_INVESTIGATION.md for the type and value evidence.
"""
from __future__ import annotations

from dataclasses import dataclass
import math
import struct

from wire_bits import Bits, MAX_ELEMENTS, WireError, fastarray_header

COMPONENT = "/Script/ShooterGame.AresAbilitySystemComponent"
CNC = COMPONENT + "_ClassNetCache"
ACTIVE = ("ActiveGameplayEffects", 1607966964)
CNC_SLOTS = 37
#: Zero-based handles in the component RepLayout. Each (name, checksum)
#: reproduces from its complete struct chain in the tests. Nested declarations
#: can be sparse: a member is required exactly when its payload is present.
MEMBERS = {
    26: ("Def", 570893483),
    27: ("ModifiedAttributes", 3258848653),
    28: ("AttributeName", 790947287),
    29: ("Attribute", 840314780),
    30: ("AttributeOwner", 3584088066),
    31: ("TotalMagnitude", 2062819912),
    33: ("Duration", 1438116795),
    34: ("Period", 3375425322),
    35: ("ChanceToApplyToTarget", 1101390352),
    36: ("DynamicGrantedTags", 1991420379),
    37: ("DynamicAssetTags", 4037501619),
    38: ("Modifiers", 2195913871),
    39: ("EvaluatedMagnitude", 3233976608),
    41: ("StackCount", 4254687405),
    42: ("GrantedAbilitySpecs", 2733838550),
    45: ("EffectContext", 176308257),
    46: ("Level", 2278404425),
    47: ("PredictionKey", 547449980),
    48: ("GrantedAbilityHandles", 3806340731),
    51: ("StartServerWorldTime", 3431521511),
}
ITEM_HANDLES = (26, 27, 33, 34, 35, 36, 37, 38, 41, 42, 45, 46, 47, 48, 51)


@dataclass(frozen=True)
class Schema:
    members: dict
    active: tuple | None
    slots: int | None

    def check(self):
        if self.active != ACTIVE:
            raise WireError("cnc_declaration")
        if self.slots != CNC_SLOTS:
            raise WireError("cnc_slots")


class _Reader(Bits):
    def packed(self):
        start = self.pos
        value = super().packed()
        if self.pos - start != max(1, (value.bit_length() + 6) // 7) * 8:
            raise WireError("nonminimal_packed")
        return value

    def finish(self):
        if self.remaining():
            raise WireError("residual_bits")

    def constant(self, width, value):
        if self.read(width) != value:
            raise WireError("unmeasured_value")

    def number(self):
        value, = struct.unpack("<f", self.take_bytes(32))
        if not math.isfinite(value):
            raise WireError("nonfinite_float")
        return value

    def name(self):
        count = self.i32()
        if not 1 < count <= 1024:
            raise WireError("attribute_name_length")
        raw = self.take_bytes(count * 8)
        if raw[-1] or 0 in raw[:-1]:
            raise WireError("attribute_name_terminator")
        try:
            return raw[:-1].decode("utf-8")
        except UnicodeDecodeError as error:
            raise WireError("attribute_name_encoding") from error


def _fields(bits, schema, handles):
    fields = {}
    for handle in handles:
        if bits.packed() != handle + 1:
            raise WireError("member_order")
        if schema.members.get(handle) != MEMBERS[handle]:
            raise WireError(f"member_declaration_{handle}")
        fields[handle] = bits.take(bits.packed())
    if bits.packed():
        raise WireError("missing_member_terminator")
    return fields


def _array(bits, schema, handles, read):
    count = bits.packed()
    if count > MAX_ELEMENTS:
        raise WireError("array_count")
    values = []
    for i in range(count):
        if bits.packed() != i + 1:
            raise WireError("array_index")
        fields = _fields(bits, schema, handles)
        values.append(read(fields))
        for field in fields.values():
            field.finish()
    if bits.packed():
        raise WireError("missing_array_terminator")
    return values


def _attribute(fields):
    name = fields[28].name()
    path = fields[29]
    # One segment, inline FName with no instance number, same UStruct owner.
    if path.i32() != 1 or path.read(1) or path.name() != name or path.i32():
        raise WireError("attribute_path")
    owner = fields[30].packed()
    if path.packed() != owner or owner % 2 == 0:
        raise WireError("attribute_owner")
    return {"name": name, "owner_net_guid": owner, "total_magnitude": fields[31].number()}


def _context(bits):
    bits.constant(9, 3)
    flags = bits.read(7)
    if flags > 3:
        raise WireError("context_flags")
    source = bits.packed() if flags & 1 else None
    causer = bits.packed() if flags & 2 else None
    extra = bits.read(2)
    word = bits.read(32) if extra & 1 else None
    associated = bits.packed() if extra & 2 else None
    if (source is None and extra) or 0 in (source, causer, associated):
        raise WireError("context_reference")
    return {"source_net_guid": source, "causer_net_guid": causer,
            "extra_word": word, "associated_net_guid": associated}


def _item(bits, schema):
    replication_id = bits.i32()
    fields = _fields(bits, schema, ITEM_HANDLES)
    # Only these constants were observed. The raw window retains both tag
    # containers, the empty arrays and the prediction key without invented IDs.
    for h, width, value in ((36, 1, 1), (37, 1, 1), (42, 16, 0), (47, 2, 0), (48, 16, 0)):
        fields[h].constant(width, value)
    definition = fields[26].packed()
    if definition % 2 == 0:
        raise WireError("definition_reference")
    result = {
        "replication_id": replication_id,
        "definition_net_guid": definition,
        "modified_attributes": _array(fields[27], schema, (28, 29, 30, 31), _attribute),
        "duration": fields[33].number(),
        "period": fields[34].number(),
        "chance_to_apply_to_target": fields[35].number(),
        "evaluated_magnitudes": _array(fields[38], schema, (39,), lambda f: f[39].number()),
        "stack_count": fields[41].i32(),
        "context": _context(fields[45]),
        "level": fields[46].number(),
        "start_server_world_time": fields[51].number(),
    }
    for field in fields.values():
        field.finish()
    return result


def decode(raw: bytes, bit_count: int, schema: Schema, *, wrapped: bool) -> dict:
    """One exact update or a WireError. No per-item checksum bit, no suffix."""
    schema.check()
    bits = _Reader(raw, bit_count)
    if wrapped:
        if bits.serialize_int(schema.slots) != 1:
            raise WireError("cnc_handle")
        if bits.packed() != bits.remaining():
            raise WireError("cnc_width")
    key, base, deleted, count = fastarray_header(bits, max_items=MAX_ELEMENTS)
    changed = [_item(bits, schema) for _ in range(count)]
    bits.finish()
    ids = [*deleted, *(item["replication_id"] for item in changed)]
    if len(set(ids)) != len(ids):
        raise WireError("duplicate_replication_id")
    return {"array_replication_key": key, "base_replication_key": base,
            "deleted_replication_ids": deleted, "changed_items": changed}
