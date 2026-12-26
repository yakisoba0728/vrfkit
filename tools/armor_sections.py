"""Join an armor item to an exact DamageableComponent array element.

The parent array is the source of the leaves, independently of whether an
exporter expanded it. The position of the attached section varies. Damage
and the sum of all section deltas are measurements from different windows.
"""
from __future__ import annotations

import math
import struct

import armor_wire as wire
from continuous_values import scalar
import extract_section_observations as observations
from force_damage import BASE, CNC, DIRECT, LATE, MIDDLE, POINT
import rpc_signatures as sig
from wire_bits import ExactBits, WireError, same_coordinates

BUILDS = {sig.PREFIX + b for b in sig.BUILDS}
RESET = "MulticastSectionLifeChange"
INDEX = "LifeChangeEventIndex"
PARENT = "LifeChangeEvents"
TAKEN = "DamageTaken"
INDEX_CHECKSUMS = {POINT: 3084601965, DIRECT: 3814972267, RESET: 4106646596}
PATHS = {CNC, *(BASE + ":" + fn for fn in INDEX_CHECKSUMS)}
NAMES = {fn + "." + member for fn in INDEX_CHECKSUMS for member in (PARENT, INDEX, TAKEN)
         if fn != RESET or member != TAKEN}


def grouped(rows):
    """DamageTaken starts each damage call. The reset begins at the array."""
    pending = []
    for i, row in rows:
        name = row["field_name"] or ""
        if pending and (name.endswith("." + TAKEN) or name == RESET + "." + PARENT):
            yield pending
            pending = []
        pending.append((i, row))
        if name.endswith("." + INDEX):
            yield pending
            pending = []
    if pending:
        yield pending


def _scope(reader, fn, first):
    version = reader.version
    if (reader.checkpoint or first.get("checkpoint_index") is not None or first.get("checkpoint_id") is not None
            or reader.schema.build not in BUILDS
            or (fn != RESET and reader.schema.build not in wire.BUILDS)):
        raise WireError("armor_damage_population")
    cache_handle, crc = observations.ROUTES[fn][:2]
    if fn == RESET and version < "12.01":
        cache_handle = 5
    if first["group_path"] != CNC or first["handle"] != cache_handle:
        raise WireError("armor_damage_cache")
    reader.slots(CNC, 6 if version < "12.01" else 9)
    reader.schema.require(CNC, cache_handle, fn, crc)
    path = BASE + ":" + fn
    if fn == RESET:
        slots, index = 12, 10
    else:
        # The outer cache, the array and the trailing event index moved at
        # different releases. Do not infer one handle from another.
        added = sum(version >= branch for branch in ("12.01", "12.08", "13.01", "13.10"))
        slots = (44 if fn == POINT else 36) + added
        index = 23 if version in LATE else 22 if version in MIDDLE else 21
    reader.slots(path, slots)
    reader.schema.require(path, index, INDEX, INDEX_CHECKSUMS[fn])
    return path


def _leaf(bits, handle):
    if bits.packed() != handle + 1:
        raise WireError("armor_damage_member_order")
    return bits.take(bits.packed())


def _float(leaf):
    value, = struct.unpack("<f", leaf.take_bytes(32))
    leaf.finish()
    if not math.isfinite(value):
        raise WireError("armor_damage_number")
    return value


def _split_loss(reader, row, fn, attached, prior, total, amount, alive):
    """The mixed case depletes plasma before the explicit null entry."""
    if (reader.version != "13.04" or fn != DIRECT or len(prior) != 3 or alive
            or not attached or attached["item_class"] != wire.PLASMA
            or not -25 <= attached["delta"] < 0 or amount != -total):
        return False
    actor = row["actor_net_guid"]
    opening = reader.actors.at(actor, row)
    if not opening or opening["class_path"] != "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C":
        return False
    if any(life or flag for _, life, _, flag in prior):
        return False
    for (section, _, delta, _), name in zip(prior[1:], ("ShieldDamageSection", "HealthDamageSection")):
        if section & 1 or delta or reader.registry.get(section) != (name, actor):
            return False
    return True


def _array(reader, row, fn, handles, amount):
    wire.typed(row, None)
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    if bits.end % 8 and bits.raw[-1] >> (bits.end % 8):
        raise WireError("armor_damage_padding")
    count = bits.packed()
    if not 1 <= count <= 4:
        raise WireError("armor_damage_size")
    seen, missing, total, attached = set(), 0, 0., None
    null_element, prior = None, []
    for i in range(count):
        if bits.packed() != i + 1:
            raise WireError("armor_damage_index")
        ref = _leaf(bits, handles[0])
        section = ref.packed()
        ref.finish()
        if section in seen:
            raise WireError("armor_damage_reference")
        seen.add(section)
        life = _float(_leaf(bits, handles[1]))
        delta = _float(_leaf(bits, handles[2]))
        alive = _leaf(bits, handles[3])
        flag = bool(alive.read(1))
        alive.finish()
        if bits.packed():
            raise WireError("armor_damage_extra_member")
        total += delta
        if not section:
            # Most null entries carry the entire change after two or
            # three zero sections. Keep the null delta unassigned even
            # when the first section took part of the loss.
            if fn == RESET or i < 2 or i != count - 1 or life != 0 or delta >= 0:
                raise WireError("armor_damage_null")
            if (any(v or d for _, v, d, _ in prior)
                    and not _split_loss(reader, row, fn, attached, prior, total, amount, flag)):
                raise WireError("armor_damage_null")
            null_element = {"element_index": i, "section_net_guid": 0, "life": life,
                            "delta": delta, "alive_after": flag}
            continue
        prior.append((section, life, delta, flag))
        name, outer = reader.registry.get(section, (None, None))
        missing += name is None
        if name != sig.ARMOR:
            continue
        actor = reader.actors.at(outer, row)
        if (section & 1 or attached is not None or not actor or actor["class_path"] not in wire.ITEMS
                or reader.schema.build not in wire.BUILDS):
            raise WireError("armor_damage_item")
        item = actor["class_path"]
        if (not 0 <= life <= (50 if item == wire.HEAVY else 25)
                or delta > 0 or (fn == RESET and delta != 0)):
            raise WireError("armor_damage_range")
        attached = {"item_net_guid": outer, "actor_open_ordinal": actor["physical_row_ordinal"],
                    "item_class": item, "section_net_guid": section, "element_index": i,
                    "life": life, "delta": delta, "alive_after": flag}
    if bits.packed():
        raise WireError("armor_damage_extra_element")
    bits.finish()
    return {"element_count": count, "unresolved_references": missing, "delta_sum": total,
            "armor": attached, "null_element": null_element}


def decode(reader, rows):
    """Decode one ordered projection ending in LifeChangeEventIndex."""
    if not rows or len(rows) > 3:
        raise WireError("armor_damage_group")
    first = rows[0][1]
    fn = (first["field_name"] or "").partition(".")[0]
    if fn not in INDEX_CHECKSUMS:
        raise WireError("armor_damage_function")
    path = _scope(reader, fn, first)
    expected = (PARENT, INDEX) if fn == RESET else (TAKEN, PARENT, INDEX) if len(rows) == 3 else (TAKEN, INDEX)
    if len(rows) != len(expected):
        raise WireError("armor_damage_parameters")
    parent, members, checksums = observations.array_layout(fn, reader.schema.build)
    previous, amount, array_row = -1, None, None
    elements = dict.fromkeys(("element_count", "unresolved_references", "delta_sum", "armor", "null_element"))
    for (i, row), suffix in zip(rows, expected):
        if (type(i) is not int or i <= previous or not same_coordinates(row, first)
                or row.get("checkpoint_index") is not None or row.get("checkpoint_id") is not None
                or row["field_name"] != fn + "." + suffix):
            raise WireError("armor_damage_coordinates")
        previous = i
        crc = INDEX_CHECKSUMS[fn] if suffix == INDEX else checksums[parent if suffix == PARENT else 0]
        if row["compatible_checksum"] != crc:
            raise WireError("armor_damage_checksum")
        if suffix == TAKEN:
            reader.schema.require(path, 0, TAKEN, crc)
            wire.typed(row, float)
            amount = scalar(row, "<f", "value_f64")
        elif suffix == PARENT:
            reader.schema.require(path, parent, PARENT, crc)
            for h, name in members.items():
                reader.schema.require(path, h, name, checksums[h])
            array_row = i
            elements = _array(reader, row, fn, tuple(members), amount)
        else:
            wire.typed(row, int)
            index = scalar(row, "<i", "value_i64")
            if index <= 0:
                raise WireError("armor_damage_event_index")
    char_open = None
    if elements["armor"]:
        character = first["actor_net_guid"]
        opening = reader.actors.at(character, first)
        handler = first["object_net_guid"]
        if (not opening or opening["channel_index"] != first["channel_index"] or not handler or handler & 1
                or reader.registry.get(handler) != ("DamageHandlerComponent", character)):
            raise WireError("armor_damage_handler")
        char_open = opening["physical_row_ordinal"]
    total = elements["delta_sum"]
    return {"function": fn, "event_index": index, "array_row_ordinal": array_row,
            "damage_taken": amount, "character_open_ordinal": char_open,
            "damage_residual": amount + total if total is not None and amount is not None else None, **elements}
