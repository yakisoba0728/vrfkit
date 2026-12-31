"""A replicated cast, item in slot four, and matched charge/cooldown counters."""
from __future__ import annotations

from vrfkit_tools.parquet.ability_updates import ARRAY, DECLARED, GROUP
from .custody import INVENTORY, SLOT
from .evidence import Window, actor, delta, field, packed, ref
from .match import GAME, IDENTITY, PHASES, STATE, basic_export, snapshot

CHARGE = "/Script/ShooterGame.EquipmentChargeComponent"
COOL = "/Game/Characters/Components/Comp_Ability_CooldownComponent.Comp_Ability_CooldownComponent_C"
ABILITY = "/Game/Characters/Hunter/S0/Ability_Q/Ability_Hunter_Q_Arrow.Ability_Hunter_Q_Arrow_C"
ELAPSED = "GamePhaseElapsedTime"
WORLD = "ReplicatedWorldTimeSecondsDouble"
TABLE = "/Game/Characters/Global/StringTables/Characters_Global_Strings.Characters_Global_Strings"
GROUPS = {
    GROUP: DECLARED, GAME: {**PHASES[GAME], 20: (ELAPSED, 2292253072), 21: (WORLD, 3201434597)},
    STATE: {**IDENTITY[STATE], 20: ("UniqueId", 1496955607)}, ABILITY: {11: ("Owner", 1022089157)},
    INVENTORY: {6: ("ItemSlots", 926099520)}, SLOT: {0: ("Contents", 914122246)},
    CHARGE: {2: ("AuthResourceAmount", 4065072363)}, COOL: {2: ("CooldownSeconds", 2835612280),
                                                         3: ("StartTimeStamp", 1629969259), 4: ("CooldownActive", 1670815227)},
}
REGISTRY = [dict(net_guid=k, path=label, outer_net_guid=owner) for k, label, owner in (
    (10, "InventoryComponent", 8), (12, "ItemSlot", 8), (16, "EquipmentCharge", 14),
    (18, "Comp_Ability_CooldownComponent", 14), (20, "Comp_AbilityStatisticsReplicator", 8))]


def synthetic_token():
    return "-".join("0" * n for n in (8, 4, 4, 4, 12))


def string_data(text):
    return packed("i", len(text) + 1)[0] + text.encode("ascii") + b"\0"


def identity(ms=210):
    raw = b"\xf8" + string_data("Riot") + string_data(synthetic_token())
    return field("UniqueId", ms, 6, bits=(raw, len(raw) * 8), group=STATE, handle=20, checksum=1496955607)


def localized(label):
    return (Window().put(0, 32).put(11, 8).put(0, 1).raw(string_data(TABLE)).put(0, 32)
            .raw(string_data(label)).done())


def cast(ms=410, *, initial=True, effect=True, location=(4, 5, 6), amount=0.75, target=6, slot=4):
    rows, leaves = [], []
    prefix = ARRAY + "[0]"

    def add(h, value, bits, path=None):
        rows.append(field(path or prefix + "." + DECLARED[h][0], ms, 8, value, bits=bits,
                          group=GROUP, handle=h, object_net_guid=20))
        return h, bits

    if initial:
        who = string_data(synthetic_token())
        leaves.extend([add(3, synthetic_token(), (who, len(who) * 8)), add(4, slot, packed("B", slot)),
                       add(5, 0, packed("i", 0)), add(6, 4, packed("B", 4)), add(7, 0.25, packed("f", 0.25)),
                       add(8, "(1,2,3)", packed("ddd", 1, 2, 3))])
    if location is not False:
        payload = delta((0, [(10, packed("ddd", *location))])) if location else delta()
        leaves.append(add(9, None, payload))
        if location:
            add(10, str(location), packed("ddd", *location), prefix + "." + DECLARED[9][0] + "[0]")
    if initial:
        leaves.append(add(12, 0, packed("i", 0)))
    if effect:
        def nested(h, value, bits):
            path = prefix + ".Effects[0]."
            if h >= 19:
                path += "AffectedTargetsArray[0]."
            return add(h, value, bits, path + DECLARED[h][0])

        label = "EnemiesBlinded"
        effect_fields = []
        if initial:
            effect_fields = [nested(14, 0, (b"\0", 7)), nested(15, label, localized(label)),
                             nested(16, 1.0, packed("f", 1.0)), nested(17, 0.25, packed("f", 0.25))]
        changes = [nested(19, target, ref(target))] if initial else []
        changes.append(nested(20, amount, packed("f", amount)))
        effect_fields.append((18, delta((0, changes))))
        leaves.append((13, delta((0, effect_fields))))
    rows.append(field(ARRAY, ms, 8, handle=2, checksum=576266545, group=GROUP,
                      bits=delta((0, leaves)), object_net_guid=20))
    return rows


def item(path, h, ms, value, **updates):
    label, crc = GROUPS[path][h]
    obj, who = {ABILITY: (None, 14), CHARGE: (16, 14), COOL: (18, 14), GAME: (None, 2),
                INVENTORY: (10, 8), SLOT: (12, 8)}[path]
    if path in (INVENTORY, SLOT, ABILITY):
        bits = ref(value)
    elif path == COOL and h == 4:
        bits = bytes([int(value)]), 1
    else:
        kind = "i" if path == CHARGE else "f" if label == ELAPSED else "d"
        bits = packed(kind, value)
    return {**field(label, ms, who, value, group=path, handle=h, checksum=crc, object_net_guid=obj, bits=bits), **updates}


def setup_fields():
    return [identity(), item(ABILITY, 11, 230, 8), item(INVENTORY, 6, 240, 12), item(SLOT, 0, 250, 14)]


def observations():
    rows = [*setup_fields(), item(CHARGE, 2, 270, 2), item(COOL, 2, 280, 0.25), item(GAME, 20, 410, 0.25),
            item(GAME, 21, 410, 8.0), item(CHARGE, 2, 410, 1), item(COOL, 3, 410, 8.0),
            item(COOL, 4, 410, True), *cast(), *cast(510, initial=False, location=None, amount=1.0),
            item(COOL, 4, 660, False), item(CHARGE, 2, 660, 2)]
    return rows


def ability_export(root, **options):
    checkpoint = [item(CHARGE, 2, 410, 1), item(COOL, 2, 410, 0.25), item(COOL, 3, 410, 8.0), item(COOL, 4, 410, True)]
    saved = snapshot({name: GROUPS[name] for name in (CHARGE, COOL)}, checkpoint,
                     [actor(14, ABILITY, time=410)], REGISTRY[2:4])
    data = dict(actors=[actor(14, ABILITY)], fields=observations(), registry=REGISTRY, groups=GROUPS)
    return basic_export(root, **{**data, **saved, **options})
