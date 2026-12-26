"""Check the reverse item Owner and direct transfers into a bound slot."""
from __future__ import annotations

from collections import defaultdict

import pyarrow as pa
import pyarrow.compute as pc

from effect_links import actor_ref, witness
from extract_gameplay_effects import COLUMNS
from inventory_slots import INVENTORY, SINGLE, slot_value
from replication_schema import main_declarations
from wire_bits import OTHER_TYPED, WireError, iter_selected, same_coordinates, text_mask


def _observe(windows, row, ordinal, value, status):
    windows.append({**witness(row, ordinal, value), "population": "fields",
                    "checkpoint_index": None, "checkpoint_id": None, "status": status})


def _owners(export, ids):
    actors = pa.array(sorted(ids), pa.uint32())

    def mask(batch):
        return pc.and_(text_mask(batch, "field_name", pc.equal, "Owner"),
                       pc.is_in(batch.column("actor_net_guid"), actors))

    return iter_selected(export / "fields.parquet", [*COLUMNS, "value_i64"], mask,
                         probe_columns=["field_name", "actor_net_guid"], presence=OTHER_TYPED)


def _inventory(export, build, targets, scene, declared, guids, windows, counts):
    """Keep the latest *preceding* slot binding, including clears and errors."""
    actors = pa.array(sorted({k[0] for k in targets}), pa.uint32())

    def mask(b):
        names = text_mask(b, "field_name",
                          lambda col: pc.or_(pc.equal(col, "Contents"), pc.equal(col, "ItemSlots")))
        return pc.and_(pc.is_in(b.column("actor_net_guid"), actors), names)

    slots, received = {}, defaultdict(list)
    for ordinal, row in iter_selected(export / "fields.parquet", [*COLUMNS, "value_i64"], mask,
                                       probe_columns=["actor_net_guid", "field_name"], presence=OTHER_TYPED):
        actor, group, name = row["actor_net_guid"], row["group_path"], row["field_name"]
        obj, time, h = row["object_net_guid"], row["time_ms"], row["handle"]
        if (group, name) == (INVENTORY, "ItemSlots"):
            if type(h) is int:
                slots.pop((actor, h - 2), None)
            else:
                slots = {k: v for k, v in slots.items() if k[0] != actor}
        elif (group, name) != (SINGLE, "Contents") or (actor, time) not in targets:
            continue
        try:
            if (not obj or not same_coordinates(row, row) or not scene.live_class(actor, row).endswith("_PC_C")
                    or scene.channel(actor, row) != row["channel_index"]
                    or declared.get(group, {}).get(h) != (name, row["compatible_checksum"])):
                raise WireError("transfer_identity")
            index, decoded = slot_value(row, build)
            if group == INVENTORY:
                if guids.get(obj) != ("InventoryComponent", actor):
                    raise WireError("transfer_inventory")
                slots[actor, index] = (obj, decoded, ordinal, time, row["packet_id"])
                value = decoded
            else:
                value = decoded[0][1]
                options = [(slot, inv, ix) for (a, slot), (inv, ref, ix, t, p) in slots.items()
                           if a == actor and ref == obj and t <= time and p <= row["packet_id"]]
                received[actor, time, value].append((ordinal, obj, row["packet_id"], options))
        except WireError as error:
            _observe(windows, row, ordinal, None, str(error))
        else:
            _observe(windows, row, ordinal, value, "decoded")

    for (actor, time), entries in targets.items():
        for pickup, owner_ordinal, owner_packet in entries:
            matches = received[actor, time, pickup["item_net_guid"]]
            if len(matches) != 1:
                continue
            ordinal, slot_guid, packet, options = matches[0]
            if len(options) != 1 or packet <= owner_packet or ordinal <= owner_ordinal:
                continue
            index, inventory, slot_ordinal = options[0]
            pickup["inventory_transfer"] = {
                "character_net_guid": actor, "time_ms": time, "slot_index": index,
                "inventory_net_guid": inventory, "slot_net_guid": slot_guid, "slot_row_ordinal": slot_ordinal,
                "contents_row_ordinal": ordinal, "owner_row_ordinal": owner_ordinal}
            counts["inventory_transfers"] += 1


def attach(export, manifest, pickups, scene, guids, windows, counts):
    """An item's Owner can arrive either side of its new actor's open packet.
    Only check the reciprocal edge on the same tick as that exact actor."""
    if not pickups:
        return
    declared = main_declarations(manifest)
    expected = defaultdict(list)
    for pickup in pickups:
        item = pickup["item_net_guid"]
        pickup["inventory_transfer"] = None
        for role in ("pickup", "release", "landing"):
            if actor := pickup[role]:
                actor["owner_row_ordinal"] = None
                expected[item, actor["open"]["time_ms"]].append((pickup, actor))
        if pickup["release"] and pickup["release"]["close"] and not pickup["landing"]:
            expected[item, pickup["release"]["close"]["time_ms"]].append((pickup, None))

    writes, transfers = defaultdict(list), defaultdict(list)
    for ordinal, row in _owners(export, {item for item, _ in expected}):
        key = row["actor_net_guid"], row["time_ms"]
        if key in expected:
            writes[key].append((ordinal, row))
    for (item, time), rows in writes.items():
        for ordinal, row in rows:
            try:
                if len(rows) != 1 or len(expected[item, time]) != 1:
                    raise WireError("transfer_ambiguous")
                (pickup, actor), = expected[item, time]
                if (not same_coordinates(row, row) or scene.live_class(item, row) != row["group_path"]
                        or scene.channel(item, row) != row["channel_index"]):
                    raise WireError("transfer_item")
                owner = actor_ref(row, declared)
                if actor:
                    if owner != actor["actor_net_guid"]:
                        raise WireError("transfer_owner")
                    actor["owner_row_ordinal"] = ordinal
                    counts["reciprocal_items"] += 1
                elif (scene.live_class(owner, row).endswith("_PC_C")
                      and row["packet_id"] > pickup["release"]["close"]["packet_id"]):
                    transfers[owner, time].append((pickup, ordinal, row["packet_id"]))
            except WireError as error:
                _observe(windows, row, ordinal, None, str(error))
            else:
                _observe(windows, row, ordinal, owner, "decoded")
    if transfers:
        _inventory(export, manifest["replay_build"], transfers, scene, declared, guids, windows, counts)
