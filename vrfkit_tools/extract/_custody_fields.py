"""Checked custody roles and optional controller input associations."""
from __future__ import annotations

from ..parquet import gun_requests as requests
from ..parquet.equippable_table import FIREARM_CLASSES
from ..parquet.input_actions import CONTROLLER, Inputs
from ..parquet.input_event import BUILDS as INPUT_BUILDS
from ..parquet.inventory_slots import BUILDS, INVENTORY, LEGACY, SHIFTED, SINGLE, actor_ref, row_reference, slot_value
from ..parquet.parameters import CACHE, parameters, ref, small, transform
from ..parquet.tactical_signals import DIRECT
from ..wire import WireError, check_typed_column, empty_payload, same_coordinates
from ._custody_types import Input, Pickup, Write

FLIGHT = "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C"
GROUND = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C"
PASSIVE = "/Game/Characters/Paprika/S0/Passive/Ability_Paprika_Passive_Telekinesis.Ability_Paprika_Passive_Telekinesis_C"
DECOY = "/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2.Pawn_Stealth_4_Decoy_V2_C"
SPIKE = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C"
OWNER, SOURCE, ATTACH = "Owner", "Instigator", "AttachParent"
RESTRICT, PERSIST, STORE = "PreventPickupCharacter", "bInPersistentData", "MulticastOnItemMovedToPersistentData"
PICKUP = "MulticastItemPickedUp"
PARAMS = "/Script/ShooterGame.ShooterCharacter:" + PICKUP
ITEM = PICKUP + ".Item"
F_ITEM, G_ITEM, SILENT = "MyEquippable_0", "MyEquippable", "bIsSilentDrop"
EQUIP, LEGACY_EQUIP = "NewCurrentEquippable", "CurrentEquippable"
HANDS = EQUIP, LEGACY_EQUIP
CREATOR, PULLED, START, USABLE = "CreatedByCharacter", "PulledEquippable", "LevitateTargetStart Location", "UsableTarget"
SESSION, PURCHASE_SOURCE = "bIsCurrentSessionPurchase", "PurchasableTransactionSource"
MARKERS = {SESSION, PURCHASE_SOURCE, requests.BUYER, requests.ASSET}
PROXY = {GROUND: "ground", FLIGHT: "flight"}
PASSIVE_SLOTS = {11: OWNER, 13: SOURCE, 58: CREATOR, 59: USABLE, 60: START, 61: PULLED}
GUN_FIELDS = {OWNER, SOURCE, ATTACH, RESTRICT, PERSIST}
ROLES = {FLIGHT: {F_ITEM, SILENT}, GROUND: {G_ITEM, "LastOwner", SILENT}, PASSIVE: set(PASSIVE_SLOTS.values())}
PROBES = set.union(GUN_FIELDS, MARKERS, *ROLES.values(), {*HANDS, "ItemSlots", "Contents", "Money", STORE})
SLOTS = {
    ATTACH: (4, 3846863854), PERSIST: (14, 4104327948), G_ITEM: (15, 1963593980),
    "LastOwner": (16, 1947103186), CREATOR: (58, 2035145197), PULLED: (61, 3530381729),
    USABLE: (59, 3870250942), START: (60, 2714477478), SESSION: (3, 813917227),
    PURCHASE_SOURCE: (5, 2048697847),
}


def _shape(roster, row, handle, crc, column="value_i64"):
    fields = roster.declared.get(row["group_path"], {})
    if (roster.build not in BUILDS or (row["handle"], row["compatible_checksum"]) != (handle, crc)
            or fields.get(handle) != (row["field_name"], crc) or not same_coordinates(row, row)):
        raise WireError("item_declaration")
    check_typed_column(row, column, "item_column")


def _dynamic(value):
    if value & 1:
        raise WireError("item_dynamic")
    return value


def _usable(registry, target):
    if target & 1:
        label, level = registry.get(target, (None, None))
        container, world = registry.get(level, (None, None))
        name, package = registry.get(world, (None, None))
        path, outer = registry.get(package, (None, None))
        if (not label or not all(g and g & 1 for g in (level, world, package))
                or container != "PersistentLevel" or not name or not path or not path.startswith("/Game/Maps/")
                or outer is not None or path.rsplit("/", 1)[-1] != name):
            raise WireError("target_level")
    return target


def actor_value(roster, row, path):
    name, version = row["field_name"], roster.build.rsplit("-", 1)[-1]
    if name == STORE:
        cache, h = path + CACHE, row["handle"]
        if (row["object_net_guid"] is not None or row["group_path"] != cache or h not in (0, 1)
                or not same_coordinates(row, row) or row["compatible_checksum"] is not None or not empty_payload(row)
                or roster.declared.get(cache, {}).get(h) != (name, 1442559848)):
            raise WireError("storage_marker")
        check_typed_column(row, None, "storage_overlay")
        return True
    if row["object_net_guid"] is not None or row["group_path"] != path:
        raise WireError("item_actor")
    if name in (OWNER, SOURCE):
        return _dynamic(actor_ref(row, roster.declared))
    if name == RESTRICT:
        handle = 58 if "11.08" < version <= "11.11" else 57 if version <= "12.08" else 55
        spec = handle, 1492247966
    elif name == F_ITEM:
        spec = (15 if version <= "11.10" else 16), 3821026743
    elif name == SILENT:
        if path == FLIGHT and row["handle"] not in (14, 15):
            raise WireError("item_scope")
        spec = (17 if path == GROUND else row["handle"]), 3219112714
    else:
        spec = SLOTS[name]
    if name in (SILENT, PERSIST):
        _shape(roster, row, *spec, "value_bool")
        return small(row, 1, boolean=True)
    if name == START:
        _shape(roster, row, *spec, "value_str")
        return transform(row)
    _shape(roster, row, *spec)
    target = row_reference(row)
    return _usable(roster.registry, target) if name == USABLE else _dynamic(target)


def inventory(roster, row):
    obj, actor, key = row["object_net_guid"], row["actor_net_guid"], row["field_name"]
    path, h = row["group_path"], row["handle"]
    if not obj or obj & 1 or actor == obj or not same_coordinates(row, row):
        raise WireError("slot_component")
    if path == INVENTORY:
        if roster.registry.get(obj) != ("InventoryComponent", actor):
            raise WireError("inventory_outer")
        if key in HANDS:
            index = 21 + (roster.build in SHIFTED)
            if key == LEGACY_EQUIP:
                index += 7 if roster.build in LEGACY else 8
            _shape(roster, row, index, 3387035138 if key == EQUIP else 1729235497)
            return _dynamic(row_reference(row))
    else:
        label, owner = roster.registry.get(obj, (None, None))
        if owner not in (None, actor) or label not in ("ItemSlot", None):
            raise WireError("slot_outer")
    if roster.declared.get(path, {}).get(h) != (key, row["compatible_checksum"]):
        raise WireError("slot_declaration")
    _, decoded = slot_value(row, roster.build)
    return decoded[0][1] if path == SINGLE else decoded


def purchase(roster, row):
    key = row["field_name"]
    if key in requests.PROPERTIES:
        return requests.property_value(roster, row)
    requests.check_component(roster, row["actor_net_guid"], row["object_net_guid"])
    flag = key == SESSION
    _shape(roster, row, *SLOTS[key], "value_bool" if flag else "value_i64")
    return small(row, 1 if flag else 5, boolean=flag)


def pickup(roster, run):
    first, row = run[0]
    opened = roster.actors.on_channel(row)
    group, h = row["group_path"], row["handle"]
    if (not opened or roster.build not in BUILDS or opened["class_path"] not in DIRECT
            or group != opened["class_path"] + CACHE or h not in (8, 9, 10)
            or h == 10 and not opened["class_path"].endswith("/Mage_PC.Mage_PC_C")
            or row["object_net_guid"] is not None or roster.declared.get(group, {}).get(h) != (PICKUP, 2414716831)
            or len(run) not in (1, 2)):
        raise WireError("pickup_route")
    slots = {0: ("Item", 605665233), 1: ("bCurrentWasDropped", 2730324422)}
    args = parameters(run, PICKUP, slots, roster.declared.get(PARAMS, {}), ["Item"])
    item = ref(args["Item"])
    if not item or item & 1:
        raise WireError("pickup_reference")
    flag = small(args["bCurrentWasDropped"], 1, boolean=True) if "bCurrentWasDropped" in args else None
    body = roster.link(row["actor_net_guid"], row, first)
    return Pickup(Write.read(first, row, item), run[-1][0], flag, body and body.state)


def inputs(source, roster):
    """A drop or relinquish input needs a reciprocal body on the same controller."""
    if roster.build not in INPUT_BUILDS:
        return (), None
    reader = Inputs(source, roster.declared)
    observations = []
    for item in reader.records():
        action, link, row = item["input"], item["association"], item["identity"]
        if not action or link["status"] != "mapped" or row["object_net_guid"] is not None:
            continue
        button = action["tag"] == 0 and action["code"] == 6 and action["pressed"]
        if not button and action["tag"] != 8:
            continue
        live = roster.actors.on_channel(row)
        if not live or live["class_path"] + CACHE != CONTROLLER:
            continue
        i = item["player_parameter"]["physical_row_ordinal"]
        state, pawn = link["state_net_guid"], link["character_net_guid"]
        body = roster.link(pawn, row, i)
        if body and body.state == state:
            observations.append(Input(i, row["time_ms"], state, pawn, action.get("item_net_guid"), button))
    return tuple(observations), reader.calls
