"""Scoped inventory bindings, sparse content deltas and their physical witnesses."""
from __future__ import annotations

from typing import NamedTuple

from ..wire import InputError, WireError, exact_ref, has_other_typed, is_u32, parse_array, same_coordinates
from .export_scan import SAMPLED_29, release_builds

INVENTORY = "/Script/ShooterGame.AresInventory"
SINGLE = "/Script/ShooterGame.ItemSlot"
MULTI = "/Script/ShooterGame.MultiItemSlot"
MODIFIER = "/Script/ShooterGame.SlotModifierComponent"
SLOT_FIELDS = {(INVENTORY, "ItemSlots"), (SINGLE, "Contents"), (MULTI, "MultiContents")}
MODIFIER_FIELDS = {(INVENTORY, "SlotModifiers"), *((MODIFIER, name) for name in
                                                   ("TargetSlot", "AddedCompatibility", "Inventory"))}
SLOT_CHECKSUMS = (3092365079, 15587442, 307787676, 2867073273, 926099520, 2408533797, 2637881547,
                  629573550, 2112198648, 3311005853, 3622592371, 1867528214, 4068933807, 1245407178,
                  1485752356, 3761418049, 3897092232)
BUILDS = SAMPLED_29
LEGACY = release_builds("11.06 11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03")
SHIFTED = release_builds("13.09 13.10 13.11 china-13.11")
INLINE = BUILDS - LEGACY - SHIFTED
REFERENCES = {"Instigator": (13, 220456479), "Owner": (11, 1022089157)}


def reference(raw: bytes, width: int, typed=None) -> int:
    try:
        value = exact_ref(raw, width)
    except InputError as exc:
        raise WireError("reference_width") from exc
    if typed is not None and (not is_u32(typed) or typed != value):
        raise WireError("reference_disagreement")
    return value


def row_reference(row) -> int:
    return reference(row["raw_bits"], row["bit_count"], row.get("value_i64"))


def actor_ref(row, declared) -> int:
    name = row.get("field_name")
    if (name not in REFERENCES or row.get("object_net_guid") is not None or has_other_typed(row)
            or not same_coordinates(row, row) or REFERENCES[name] != (row["handle"], row["compatible_checksum"])
            or declared.get(row["group_path"], {}).get(row["handle"]) != (name, row["compatible_checksum"])):
        raise WireError("actor_reference_identity")
    return row_reference(row)


def _members(raw, width, handles, prior=0):
    try:
        delta = parse_array(raw, width, set(handles))
    except InputError as exc:
        raise WireError("inventory_array") from exc
    n, count, leaves = delta
    prefix = count == n or (handles == (2,) and n == prior and n in (2, 3) and 0 < count < n)
    append = handles == (2,) and count and prior + count == n
    if n > 127 or not (prefix or append):
        raise WireError("inventory_members")
    lower = 0 if prefix else prior
    expected = [(i, h) for i in range(lower, lower + count) for h in handles]
    if [leaf[:2] for leaf in leaves] != expected:
        raise WireError("inventory_members")
    if width != (1 + count + len(leaves)) * 16 + sum(leaf.width for leaf in leaves):
        raise WireError("inventory_framing")
    return n, leaves


def multi_contents(raw, width, previous_count=0):
    length, members = _members(raw, width, (2,), previous_count)
    return length, [(leaf.index, reference(leaf.payload, leaf.width)) for leaf in members]


def slot_value(row, build, previous_count=0):
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    group, name = row["group_path"], row["field_name"]
    handle, crc = row["handle"], row["compatible_checksum"]
    if has_other_typed(row) or (group == MULTI and row.get("value_i64") is not None):
        raise WireError("slot_overlay")
    if not is_u32(handle) or not is_u32(crc):
        raise WireError("slot_identity")
    if (group, name) == (INVENTORY, "ItemSlots"):
        index = handle - 2
        if not 0 <= index < 16 + (build in SHIFTED) or crc != SLOT_CHECKSUMS[index]:
            raise WireError("slot_identity")
        return index, row_reference(row)
    if (group, name, handle, crc) == (SINGLE, "Contents", 0, 914122246):
        return 1, [(0, row_reference(row))]
    if (group, name, handle, crc) == (MULTI, "MultiContents", 1, 3216223256):
        return multi_contents(row["raw_bits"], row["bit_count"], previous_count)
    raise WireError("contents_identity")


def slot_modifiers(row, build):
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    h = 25 + (build in SHIFTED)
    if has_other_typed(row) or row.get("value_i64") is not None:
        raise WireError("modifier_overlay")
    if (not is_u32(row["handle"]) or not is_u32(row["compatible_checksum"])
            or (row["group_path"], row["field_name"], row["handle"], row["compatible_checksum"])
            != (INVENTORY, "SlotModifiers", h, 94312920)):
        raise WireError("modifier_identity")
    offsets = (h + 1,) if build in LEGACY else (h + 1, h + 2)
    count, leaves = _members(row["raw_bits"], row["bit_count"], offsets)
    if count != 2:
        raise WireError("modifier_count")
    if build in LEGACY:
        ids = [reference(leaf.payload, leaf.width) for leaf in leaves]
        if len(set(ids)) != 2 or not all(v and not v & 1 for v in ids):
            raise WireError("modifier_reference")
        return [dict(component_net_guid=v) for v in ids]
    if any(leaf.width != 8 for leaf in leaves):
        raise WireError("modifier_width")
    start = 14 + (build in SHIFTED)
    if [leaf.payload[0] for leaf in leaves] != [start, 0, start + 1, 1]:
        raise WireError("unmeasured_modifier_pair")
    return [dict(target_slot=start + i, added_compatibility=i) for i in range(2)]


class _State(NamedTuple):
    row: int
    source: int | str
    value: int | list[tuple[int, int]]
    clock: tuple[int, int]

    def by(self, at) -> bool:
        return at is None or (self.clock[0] <= at[0] and self.clock[1] <= at[1])


class InventoryState:
    """Invalidate a superseded write before checking the replacement."""

    def __init__(self):
        self.slots: dict[tuple[int, int], _State] = {}
        self.items: dict[tuple[int, int], _State] = {}

    def discard(self, row):
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        if row["group_path"] != INVENTORY:
            return self.items.pop((actor, obj), None)
        if is_u32(row["handle"]):
            return self.slots.pop((actor, row["handle"] - 2), None)
        for key in list(self.slots):
            if key[0] == actor:
                del self.slots[key]
        return None

    def observe(self, ordinal, row, build):
        previous = self.discard(row)
        body, component = row["actor_net_guid"], row["object_net_guid"]
        if body == component or not all(is_u32(k) and k for k in (body, component)):
            raise WireError("slot_object")
        now = row["time_ms"], row["packet_id"]
        if not all(map(is_u32, now)) or (previous and not previous.by(now)):
            raise WireError("slot_clock")
        if row["group_path"] == INVENTORY:
            index, slot = slot_value(row, build)
            self.slots[body, index] = _State(ordinal, component, slot, now)
        else:
            known = previous.value if previous and previous.source == MULTI else []
            n, changes = slot_value(row, build, len(known))
            values = known[:n]
            for index, item in changes:
                values[index:index + 1] = [(ordinal, item)]
            self.items[body, component] = _State(ordinal, row["group_path"], values, now)

    def lookup(self, actor, index, item_index, *, at=None):
        binding = self.slots.get((actor, index)) if is_u32(actor) and is_u32(index) else None
        if not binding or not binding.by(at):
            return {"status": "unknown_slot"}
        result = dict(slot_row_ordinal=binding.row, inventory_net_guid=binding.source, slot_net_guid=binding.value)
        contents = self.items.get((actor, binding.value))
        if not contents or not contents.by(at):
            return dict(result, status="unknown_contents")
        if not is_u32(item_index) or item_index >= len(contents.value):
            return dict(result, status="index_unavailable", contents_row_ordinal=contents.row)
        row, item = contents.value[item_index]
        return dict(result, contents_row_ordinal=row, item_net_guid=item, status="observed" if item else "empty")

    def unique_item(self, actor, inventory, item, *, at=None):
        if not all(is_u32(k) and k for k in (actor, inventory, item)):
            return None
        hits = []
        for (body, slot), binding in self.slots.items():
            if body != actor or binding.source != inventory:
                continue
            contents = self.items.get((actor, binding.value))
            if contents:
                for index, (_, guid) in enumerate(contents.value):
                    if guid == item:
                        claim = self.lookup(actor, slot, index, at=at)
                        if claim["status"] == "observed":
                            hits.append(dict(claim, slot=slot, index=index))
        return hits[0] if len(hits) == 1 else None
