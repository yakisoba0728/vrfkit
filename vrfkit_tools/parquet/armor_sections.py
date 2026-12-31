"""Read armor life changes from the parent damage bytes, independently of expanded leaves."""
from __future__ import annotations

import math
import struct
from functools import lru_cache
from types import MappingProxyType
from typing import NamedTuple

from ..wire import ExactBits, WireError, field_scope, same_coordinates
from . import armor_wire as armor
from .combat_abilities import check_array
from .damage_arrays import LIFE, LIFE_KEYS
from .damage_calls import BASE, CALLS, CNC, DIRECT, POINT, layout
from .export_scan import SAMPLED_26, SAMPLED_29
from .parameters import scalar

RESET = "MulticastSectionLifeChange"
INDEX = "LifeChangeEventIndex"
AMOUNT = "DamageTaken"
ROUTES = {**CALLS, RESET: (8, 1280092974)}
PATHS = {CNC, *(BASE + ":" + name for name in ROUTES)}
NAMES = {fn + "." + key for fn in ROUTES for key in (LIFE, INDEX, AMOUNT) if key != AMOUNT or fn != RESET}
RESET_MEMBERS = MappingProxyType({
    **dict(enumerate(zip((LIFE, *LIFE_KEYS), (785272984, 1916404200, 2548634715, 1295195562, 68895389),
                         strict=True))),
    10: (INDEX, 4106646596),
})


class Element(NamedTuple):
    section: int
    life: float
    delta: float
    alive: bool


def grouped(rows):
    block = []
    for i, row in rows:
        key = row["field_name"] or ""
        if block and (key.endswith("." + AMOUNT) or key == RESET + "." + LIFE):
            yield block
            block = []
        block.append((i, row))
        if key.endswith("." + INDEX):
            yield block
            block = []
    if block:
        yield block


@lru_cache(maxsize=64)
def _signature(fn, version):
    if fn == RESET:
        return RESET_MEMBERS, 0, 12, 10
    signature, nested = layout(fn, version)
    parent = next(h for h, entry in signature.items() if entry[0] == LIFE)
    index = next(h for h, entry in signature.items() if entry[0] == INDEX)
    signature.update(enumerate(nested[parent], parent + 1))
    count = (44 if fn == POINT else 36) + sum(version >= k for k in ("12.01", "12.08", "13.01", "13.10"))
    return MappingProxyType(signature), parent, count, index


def _scope(reader, fn, first):
    version = reader.version
    if (reader.checkpoint or not field_scope(first, None) or reader.schema.build not in SAMPLED_29
            or fn != RESET and reader.schema.build not in SAMPLED_26):
        raise WireError("armor_damage_population")
    slot, checksum = ROUTES[fn]
    if fn == RESET and version < "12.01":
        slot = 5
    if (first["group_path"], first["handle"]) != (CNC, slot):
        raise WireError("armor_damage_cache")
    reader.slots(CNC, 6 if version < "12.01" else 9)
    reader.schema.require(CNC, slot, fn, checksum)
    path = BASE + ":" + fn
    signature, parent, count, index = _signature(fn, version)
    reader.slots(path, count)
    reader.schema.require(path, index, *signature[index])
    return path, signature, parent, index


def _element(bits, begin):
    def leaf(offset):
        return bits.member(begin + offset, "armor_damage_member_order")

    def number(offset):
        data = leaf(offset)
        x, = struct.unpack("<f", data.take_bytes(32))
        data.finish()
        if not math.isfinite(x):
            raise WireError("armor_damage_number")
        return x

    ref = leaf(0)
    section = ref.packed()
    ref.finish()
    life, delta = number(1), number(2)
    tail = leaf(3)
    alive = bool(tail.read(1))
    tail.finish()
    if bits.packed():
        raise WireError("armor_damage_extra_member")
    return Element(section, life, delta, alive)


def _mixed(reader, row, fn, attached, history, change, total, amount):
    if (reader.version != "13.04" or fn != DIRECT or change.alive or len(history) != 3 or not attached
            or attached["item_class"] != armor.PLASMA or not -25 <= attached["delta"] < 0 or amount != -total):
        return False
    pawn = row["actor_net_guid"]
    opening = reader.actors.at(pawn, row)
    if not opening or opening["class_path"] != "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C":
        return False
    if any(r.life or r.alive for r in history):
        return False
    return all(not r.section & 1 and not r.delta and reader.registry.get(r.section) == (name, pawn)
               for r, name in zip(history[1:], ("ShieldDamageSection", "HealthDamageSection"), strict=True))


def _array(reader, row, fn, begin, amount):
    check_array(row, "armor_typed_value", root=begin - 1)
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    bits.check_padding("armor_damage_padding")
    count = bits.packed()
    if count not in range(1, 5):
        raise WireError("armor_damage_size")
    seen, history = set(), []
    unresolved, total = 0, 0.0
    attached = missing = None
    for i in bits.array_indices(count, index_error="armor_damage_index", end_error="armor_damage_extra_element"):
        element = _element(bits, begin)
        section, life, delta, alive = element
        if section in seen:
            raise WireError("armor_damage_reference")
        seen.add(section)
        total += delta
        values = dict(element_index=i, section_net_guid=section, life=life, delta=delta, alive_after=alive)
        if not section:
            if (fn == RESET or i < 2 or i != count - 1 or life or delta >= 0 or
                    any(r.life or r.delta for r in history) and
                    not _mixed(reader, row, fn, attached, history, element, total, amount)):
                raise WireError("armor_damage_null")
            missing = values
            continue
        history.append(element)
        name, outer = reader.registry.get(section, (None, None))
        unresolved += name is None
        if name == armor.SECTION:
            actor = reader.actors.at(outer, row)
            if (section & 1 or attached or not actor or actor["class_path"] not in armor.ITEMS
                    or reader.schema.build not in SAMPLED_26):
                raise WireError("armor_damage_item")
            item = actor["class_path"]
            if not 0 <= life <= (50 if item == armor.HEAVY else 25) or delta > 0 or fn == RESET and delta:
                raise WireError("armor_damage_range")
            attached = dict(values, item_class=item, actor_open_ordinal=actor["physical_row_ordinal"], item_net_guid=outer)
    bits.finish()
    return dict(element_count=count, unresolved_references=unresolved, delta_sum=total,
                armor=attached, null_element=missing)


def decode(reader: armor.Decoder, rows):
    if not rows or len(rows) > 3:
        raise WireError("armor_damage_group")
    first = rows[0][1]
    name = (first["field_name"] or "").partition(".")[0]
    if name not in ROUTES:
        raise WireError("armor_damage_function")
    path, signature, parent, index = _scope(reader, name, first)
    order = (parent, index) if name == RESET else (0, parent, index) if len(rows) == 3 else (0, index)
    if len(rows) != len(order):
        raise WireError("armor_damage_parameters")
    elements = dict.fromkeys(("element_count", "unresolved_references", "delta_sum", "armor", "null_element"))
    previous, amount, array_row, event = -1, None, None, None
    for (i, row), h in zip(rows, order, strict=True):
        member, crc = signature[h]
        if (type(i) is not int or i <= previous or not same_coordinates(row, first) or not field_scope(row, None)
                or row["field_name"] != name + "." + member):
            raise WireError("armor_damage_coordinates")
        previous = i
        if row["compatible_checksum"] != crc:
            raise WireError("armor_damage_checksum")
        if h == index:
            armor.typed(row, int)
            event = scalar(row, "i")
            if event <= 0:
                raise WireError("armor_damage_event_index")
        elif h == parent:
            for slot in range(h, h + 5):
                reader.schema.require(path, slot, *signature[slot])
            array_row = i
            elements = _array(reader, row, name, h + 1, amount)
        else:
            reader.schema.require(path, h, member, crc)
            armor.typed(row, float)
            amount = scalar(row, "f")
    opening = None
    if elements["armor"]:
        character, handler = first["actor_net_guid"], first["object_net_guid"]
        actor = reader.actors.at(character, first)
        if (not actor or first["channel_index"] != actor["channel_index"] or not handler or handler & 1
                or reader.registry.get(handler) != ("DamageHandlerComponent", character)):
            raise WireError("armor_damage_handler")
        opening = actor["physical_row_ordinal"]
    total = elements["delta_sum"]
    return dict(elements, function=name, event_index=event, damage_taken=amount, array_row_ordinal=array_row,
                character_open_ordinal=opening, damage_residual=total + amount if total is not None and amount is not None else None)
