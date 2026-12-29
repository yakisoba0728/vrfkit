"""Two bound inventory slots, optional airborne and ground intermediaries."""
from .evidence import actor, field, packed, ref
from .match import CACHE, PAWN, STATE, basic_export, pair

GUN = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C"
INVENTORY = "/Script/ShooterGame.AresInventory"
SLOT = "/Script/ShooterGame.ItemSlot"
CALL = "MulticastItemPickedUp"
ARGS = "/Script/ShooterGame.ShooterCharacter:" + CALL
FLIGHT = "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C"
GROUND = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C"
TEAM = "/Script/ShooterGame.BombTeamComponent"
GROUPS = {
    GUN: {11: ("Owner", 1022089157), 13: ("Instigator", 220456479), 4: ("AttachParent", 3846863854),
          55: ("PreventPickupCharacter", 1492247966)},
    INVENTORY: {2: ("ItemSlots", 3092365079), 22: ("NewCurrentEquippable", 3387035138)},
    SLOT: {0: ("Contents", 914122246)}, TEAM: {2: ("241", 965928656)},
    FLIGHT: {16: ("MyEquippable_0", 3821026743)}, GROUND: {15: ("MyEquippable", 1963593980), 16: ("LastOwner", 1947103186)},
    PAWN + CACHE: {8: (CALL, 2414716831)}, ARGS: {0: ("Item", 605665233), 1: ("bCurrentWasDropped", 2730324422)},
}
REGISTRY = [dict(net_guid=k, path=label, outer_net_guid=who) for label, k, who in (
    ("InventoryComponent", 20, 8), ("InventoryComponent", 22, 14), ("ItemSlot", 24, 8),
    ("ItemSlot", 26, 14), ("BombTeam", 28, 6), ("BombTeam", 30, 12))]


def role(group, h, actor, ms, value, obj=None, **kwargs):
    key, crc = GROUPS[group][h]
    bits = ref(value) if group != TEAM else packed("B", value)
    return dict(field(key, ms, actor, value, group=group, handle=h, checksum=crc, bits=bits, object_net_guid=obj), **kwargs)


def item(h, ms, value):
    return role(GUN, h, 18, ms, value)


def slot(body, ms, value):
    return role(SLOT, 0, body, ms, value, 24 if body == 8 else 26)


def pickup(body, ms):
    return field(CALL + ".Item", ms, body, 18, group=PAWN + CACHE, handle=8, checksum=605665233, bits=ref(18))


def custody_export(root, *, route="direct", delay=0, departure=0, edit=None, **options):
    people = [actor(12, STATE), actor(14, PAWN), actor(18, GUN, 300)]
    sequence = [*pair(12, 14, 210), role(TEAM, 2, 6, 215, 0, 28), role(TEAM, 2, 12, 215, 1, 30),
                role(INVENTORY, 2, 8, 230, 24, 20), role(INVENTORY, 2, 14, 230, 26, 22),
                item(11, 300, 8), item(13, 300, 8), item(4, 300, 8), slot(8, 300, 18),
                role(INVENTORY, 22, 8, 310, 18, 20)]
    if route != "direct":
        people.extend((actor(40, FLIGHT, 400), actor(40, FLIGHT, 500, "close")))
        sequence.extend([item(11, 400, 40), item(55, 400, 8), item(13, 400, 0), item(4, 400, 40),
                         role(FLIGHT, 16, 40, 400, 18)])
        if route == "ground":
            people.extend((actor(42, GROUND, 500), actor(42, GROUND, 600, "close")))
            sequence.extend((item(11, 500, 42), item(4, 500, 42), role(GROUND, 15, 42, 500, 18),
                             role(GROUND, 16, 42, 500, 8)))
    ms = {"direct": 400, "air": 500, "ground": 600}[route]
    sequence.extend([pickup(14, ms), item(11, ms, 14)])
    if route == "direct":
        sequence.append(item(55, ms, 8))
    sequence.extend([slot(8, 400 + departure, 0), item(13, ms, 14), item(4, ms, 14),
                     slot(14, ms + delay, 18), role(INVENTORY, 22, 14, ms + delay, 18, 22)])
    sequence.sort(key=lambda r: r["time_ms"])
    if edit:
        edit(sequence, people)
    config = dict(actors=people, fields=sequence, registry=REGISTRY, groups=GROUPS)
    return basic_export(root, **{**config, **options})
