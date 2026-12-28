"""Measured inventory slot references, contents and modifier layouts.

All handles are zero based. A slot index belongs to an inventory. Its
ItemSlots reference selects a slot object which can itself change contents.
"""
from __future__ import annotations

from export_scan import is_u32, release_builds
from wire_bits import Bits, InputError, WireError, has_other_typed, parse_array

INVENTORY = "/Script/ShooterGame.AresInventory"
SINGLE = "/Script/ShooterGame.ItemSlot"
MULTI = "/Script/ShooterGame.MultiItemSlot"
MODIFIER = "/Script/ShooterGame.SlotModifierComponent"
SLOT_FIELDS = {(INVENTORY, "ItemSlots"), (SINGLE, "Contents"), (MULTI, "MultiContents")}
MODIFIER_FIELDS = {(INVENTORY, "SlotModifiers"), (MODIFIER, "TargetSlot"),
                   (MODIFIER, "AddedCompatibility"), (MODIFIER, "Inventory")}
# ItemSlots UItemSlot* with static indices 0 through 16, starting at handle 2.
SLOT_CHECKSUMS = (
    3092365079, 15587442, 307787676, 2867073273, 926099520, 2408533797,
    2637881547, 629573550, 2112198648, 3311005853, 3622592371, 1867528214,
    4068933807, 1245407178, 1485752356, 3761418049, 3897092232,
)

LEGACY = release_builds("11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03")
INLINE = release_builds("12.04 12.05 12.06 12.07 12.08 12.09 12.10 12.11 13.00 13.01 13.02 13.04 13.05 13.06 13.08")
SHIFTED = release_builds("13.09 13.10 13.11 china-13.11")
BUILDS = LEGACY | INLINE | SHIFTED


def reference(raw, width, typed=None):
    bits = Bits(raw, width)
    guid = bits.packed()
    if bits.remaining() or width != 8 * max(1, (guid.bit_length() + 6) // 7):
        raise WireError("reference_width")
    if typed is not None and (type(typed) is not int or typed != guid):
        raise WireError("reference_disagreement")
    return guid


def row_reference(row):
    """Read a canonical GUID and check any exported integer against the same wire window."""
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def _array(raw, width, handles, previous_count=0):
    try:
        count, elements, leaves = parse_array(raw, width, set(handles))
    except InputError as exc:
        raise WireError("inventory_array") from exc
    # Only MultiContents sent sparse writes. A two- or three-item list
    # can replace a nonempty prefix, preserving the rest at the same
    # indices. Otherwise an incomplete write must append to known data.
    if count == elements:
        start = 0
    elif handles == (2,) and count == previous_count and count in (2, 3) and 0 < elements < count:
        start = 0
    elif handles == (2,) and elements and previous_count + elements == count:
        start = previous_count
    else:
        raise WireError("inventory_members")
    if count > 127 or [(i, h) for i, h, _, _ in leaves] != [
            (i, h) for i in range(start, start + elements) for h in handles]:
        raise WireError("inventory_members")
    # Each observed array count, index, handle, width and terminator takes
    # exactly one IntPacked byte. An overlong header must not be accepted.
    if width != 16 + 16 * elements + sum(16 + w for _, _, w, _ in leaves):
        raise WireError("inventory_framing")
    return count, start, [(data, w) for _, _, w, data in leaves]


def multi_contents(raw, width, previous_count=0):
    """Declared size and indexed writes. An explicit zero clears that item."""
    count, start, leaves = _array(raw, width, (2,), previous_count)
    return count, [(i, reference(data, n)) for i, (data, n) in enumerate(leaves, start)]


def slot_modifiers(row, build):
    """Legacy component references or inline byte pairs. A missing property
    on a referenced component is never replaced by the inline default."""
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    h = 26 if build in SHIFTED else 25
    if has_other_typed(row) or row.get("value_i64") is not None:
        raise WireError("modifier_overlay")
    if (type(row["handle"]) is not int or type(row["compatible_checksum"]) is not int
            or (row["group_path"], row["field_name"], row["handle"], row["compatible_checksum"]) != (
                INVENTORY, "SlotModifiers", h, 94312920)):
        raise WireError("modifier_identity")
    legacy = build in LEGACY
    handles = (h + 1,) if legacy else (h + 1, h + 2)
    _, _, leaves = _array(row["raw_bits"], row["bit_count"], handles)
    if len(leaves) != 2 * len(handles):
        raise WireError("modifier_count")
    if legacy:
        guids = [reference(data, n) for data, n in leaves]
        if any(not guid or guid & 1 for guid in guids) or guids[0] == guids[1]:
            raise WireError("modifier_reference")
        return [{"component_net_guid": guid} for guid in guids]
    if any(n != 8 for _, n in leaves):
        raise WireError("modifier_width")
    pairs = [(leaves[i][0][0], leaves[i + 1][0][0]) for i in (0, 2)]
    expected = [(15, 0), (16, 1)] if build in SHIFTED else [(14, 0), (15, 1)]
    if pairs != expected:
        raise WireError("unmeasured_modifier_pair")
    return [{"target_slot": target, "added_compatibility": added} for target, added in pairs]


def slot_value(row, build, previous_count=0):
    """Return (index, slot object) or (array length, indexed item writes).

    Callers checking optional typed columns can pass their combined presence
    as other_typed. The integer projection is checked against the wire here.
    """
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    h, checksum = row["handle"], row["compatible_checksum"]
    group, name = row["group_path"], row["field_name"]
    raw, width = row["raw_bits"], row["bit_count"]
    if has_other_typed(row) or (group == MULTI and row.get("value_i64") is not None):
        raise WireError("slot_overlay")
    if not is_u32(h) or not is_u32(checksum):
        raise WireError("slot_identity")
    if (group, name) == (INVENTORY, "ItemSlots"):
        index = h - 2
        if not 0 <= index < (17 if build in SHIFTED else 16) or checksum != SLOT_CHECKSUMS[index]:
            raise WireError("slot_identity")
        return index, reference(raw, width, row["value_i64"])
    if (group, name, h, checksum) == (SINGLE, "Contents", 0, 914122246):
        return 1, [(0, reference(raw, width, row["value_i64"]))]
    if (group, name, h, checksum) == (MULTI, "MultiContents", 1, 3216223256):
        return multi_contents(raw, width, previous_count)
    raise WireError("contents_identity")


def _by(write, at):
    time, packet = write[3]
    return time <= at[0] and packet <= at[1]


class InventoryState:
    """Latest preceding raw observations in one main stream. A damaged
    binding invalidates the prior entry and leaves the selection unresolved."""

    def __init__(self):
        self.slots = {}
        self.items = {}

    def discard(self, row):
        """Invalidate an affected write before any decoding or declaration check."""
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        if row["group_path"] != INVENTORY:
            return self.items.pop((actor, obj), None)
        if is_u32(row["handle"]):
            return self.slots.pop((actor, row["handle"] - 2), None)
        else:
            # The index is lost. No previous binding on this actor is safe.
            for key in tuple(self.slots):
                if key[0] == actor:
                    del self.slots[key]

    def observe(self, ordinal, row, build):
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        prior = self.discard(row)
        if not is_u32(actor) or not is_u32(obj) or not actor or not obj or actor == obj:
            raise WireError("slot_object")
        clock = row["time_ms"], row["packet_id"]
        if not all(map(is_u32, clock)) or (prior and not _by(prior, clock)):
            raise WireError("slot_clock")
        if row["group_path"] == INVENTORY:
            index, slot = slot_value(row, build)
            self.slots[actor, index] = (ordinal, obj, slot, clock)
        else:
            key = actor, obj
            previous = prior[2] if prior and prior[1] == MULTI else []
            count, writes = slot_value(row, build, len(previous))
            items = previous[:count]
            for index, value in writes:
                if index == len(items):
                    items.append((ordinal, value))
                else:
                    items[index] = (ordinal, value)
            self.items[key] = (ordinal, row["group_path"], items, clock)

    def lookup(self, actor, index, item_index, *, at=None):
        slot = self.slots.get((actor, index)) if is_u32(actor) and is_u32(index) else None
        if slot is None or (at and not _by(slot, at)):
            return {"status": "unknown_slot"}
        ordinal, inventory, slot_guid, _ = slot
        entry = {"slot_row_ordinal": ordinal, "inventory_net_guid": inventory,
                 "slot_net_guid": slot_guid}
        contents = self.items.get((actor, slot_guid)) if slot_guid else None
        if contents is None or (at and not _by(contents, at)):
            return {**entry, "status": "unknown_contents"}
        ordinal, _, items, _ = contents
        entry["contents_row_ordinal"] = ordinal
        if not is_u32(item_index) or item_index >= len(items):
            return {**entry, "status": "index_unavailable"}
        entry["contents_row_ordinal"], guid = items[item_index]
        return {**entry, "status": "observed" if guid else "empty", "item_net_guid": guid}

    def unique_item(self, actor, inventory, item, *, at=None):
        """Return one live slot witness, suppressing absent or duplicate bindings."""
        if not all(is_u32(v) and v for v in (actor, inventory, item)):
            return None
        match = None
        for slot in range(len(SLOT_CHECKSUMS)):
            binding = self.slots.get((actor, slot))
            if not binding or binding[1] != inventory or not binding[2]:
                continue
            contents = self.items.get((actor, binding[2]))
            if not contents:
                continue
            for index, (_, guid) in enumerate(contents[2]):
                if guid != item:
                    continue
                entry = self.lookup(actor, slot, index, at=at)
                if entry["status"] == "observed":
                    if match:
                        return None
                    match = dict(entry, slot=slot, index=index)
        return match
