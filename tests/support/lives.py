"""Independent reset and revival RPCs with two movement samples in one millisecond."""
from .evidence import Window, delta, field, packed, ref
from .match import CACHE, GAME, PAWN, PHASES, actor, basic_export, observed, snapshot

RESET = "MulticastResetForRespawn"
RAISE = "MulticastReceivePlayerResurrectEvent"
DOWN = "MulticastReceivePlayerTemporaryDeathEvent_Base"
POINT_DOWN = "MulticastReceivePlayerTemporaryDeathEvent_Point"
BASE_CHECKS = (3281004884, 1516505809, 1226552024, 3298600550, 3076962444, 1657517619, 3682093735, 1070392732,
               3933280800, 1411140930, 3810534704, 3104845624, 3993067715, 3252486140, 3294617829, None, 2042618850,
               669335187, 771001449, 1114084337, 1155084058, 2019867100, 1148305278, 2655815076, 4090486400,
               3146958877, 2028869867)
POINT_CHECKS = (3904310203, 1900226622, 1588331396, 2307359271, 1742375094, 723458155, 1546568306, 1769298539,
                986524186, 898474624, 1586954979, 2985638132, 2384793873, 1890135745, 592661714, None, 674965792,
                1254512973, 3905959680, 603356211, 3028785070, 3162899581, 2355182490, 1619481474, 2665432837,
                3927311071, 777496348)
INVENTORY = "/Script/ShooterGame.AresInventory"
GAME_BASE = "/Script/ShooterGame.ShooterGameState:"
RESET_BASE = "/Script/ShooterGame.AresGameStateBase:"
PARAMETERS = {
    RESET: [("ShooterCharacter", 3160740819), ("249", 1874998526), ("Translation", 131504838), ("Scale3D", 3357891630)],
    RAISE: [("ResurrectorPlayer", 2881757195), ("ResurrectedPlayer", 2839967083),
            ("KillNumberInRoundForResurrector", 3208007951), ("KillNumberInRoundForResurrected", 2047129552)],
}
GROUPS = {
    INVENTORY: {25: ("RespawnNumber", 1835148649)},
    GAME + CACHE: {**PHASES[GAME + CACHE], 19: (RAISE, 677580070), 33: (RESET, 3355081948), 21: (DOWN, 3867273617)},
    RESET_BASE + RESET: dict(enumerate(PARAMETERS[RESET])), GAME_BASE + RAISE: dict(enumerate(PARAMETERS[RAISE])),
}
REGISTRY = [dict(net_guid=10, path="InventoryComponent", outer_net_guid=8)]


def life(ms, value, **options):
    return field("RespawnNumber", ms, 8, value, handle=25, checksum=1835148649, bits=packed("i", value),
                 group=INVENTORY, object_net_guid=10, **options)


def reset(ms=400, *, turn=0.5):
    result = []
    for (name, crc), value in zip(PARAMETERS[RESET], (8, (0, 0, turn), (1, 2, 3), (1, 1, 1)), strict=True):
        bits = ref(value) if name == "ShooterCharacter" else packed("ddd", *value)
        result.append(field(RESET + "." + name, ms, 2, value if isinstance(value, int) else str(value), group=GAME + CACHE,
                            bits=bits, handle=33, checksum=crc))
    return result


def revive(ms=400, *, caster=6, target=6):
    return [field(RAISE + "." + name, ms, 2, value, group=GAME + CACHE, handle=19, checksum=crc,
                  bits=ref(value), packet_id=ms + 1)
            for (name, crc), value in zip(PARAMETERS[RAISE][:2], (caster, target), strict=True)]


def lives_export(root, **options):
    saved = snapshot({INVENTORY: GROUPS[INVENTORY]}, [life(450, 1)], [actor(8, PAWN)], REGISTRY)
    saved["checkpoint_export_groups"][0]["declared_slots"] = 34
    rows = [life(250, 0), *reset(), *revive(), life(400, 1, packet_id=402)]
    markers = [observed("switchTeams", 150, 1), observed("characterDeath", 300, 8, 8),
               observed("characterUltimateUsed", 390, 8), observed("characterUltimateUsed", 2380, 8)]
    movement = [dict(time_ms=400, character_net_guid=8, packet_id=p, pos_x=x, pos_y=2,
                     pos_z=3, timestamp=p, yaw=angle) for p, x, angle in ((399, 8, 45), (403, 1, 60))]
    data = dict(fields=rows, registry=REGISTRY, groups=GROUPS, events=markers, movement=movement)
    return basic_export(root, **{**data, **saved, **options})


def temporary_export(root, *, bad=False):
    from .combat import DAMAGE

    declared = {i + 2: (DAMAGE[i][0], crc) for i, crc in enumerate(BASE_CHECKS) if crc is not None}
    declared.update({1: ("DownedPlayer", 3199165706), 30: ("bRecoversInstantly", 1664494080)})

    def item(h, bits, value=None):
        name, crc = declared[h]
        return field(DOWN + "." + name, 400, 2, value, group=GAME + CACHE, checksum=crc, handle=21, bits=bits)

    data = [item(1, ref(6), 6)]
    for i in (*range(10), *range(16, 27)):
        if i == 6:
            bits = Window().put(1, 6).put(1, 1).put(0, 3).done()
        elif i in (0, 1, 21):
            bits = packed("I", 0xff7fffff if i == 21 and not bad else 0)
        elif i in (2, 3, 25, 26):
            bits = (bytes([int(i == 3)]), 1)
        elif i in (22, 23, 24):
            bits = packed("i", -1 if i == 22 else 0)
        else:
            bits = packed("B", 5 if i == 19 else 0)
        data.append(item(i + 2, bits, 0 if i == 7 else None))
    data.append(item(30, (b"\1", 1), True))
    return lives_export(root, fields=data, groups={**GROUPS, GAME_BASE + DOWN: declared})


def down_call(*, point):
    """Encode a temporary down with a dealer, intact body links and no recovery flag."""
    from .combat import DAMAGE, damage

    fn, slot, checksum = (POINT_DOWN, 22, 2563080754) if point else (DOWN, 21, 3867273617)
    checks = POINT_CHECKS if point else BASE_CHECKS
    declared = {i + 2: (DAMAGE[i][0], crc) for i, crc in enumerate(checks) if crc is not None}
    declared.update({0: ("DamagerPlayer", 2447358772), 1: ("DownedPlayer", 3199165706)})

    def item(h, bits, value=None):
        name, crc = declared[h]
        return field(fn + "." + name, 400, 2, value, group=GAME + CACHE, handle=slot, checksum=crc, bits=bits)

    rows = [item(0, ref(12), 12), item(1, ref(6), 6)]
    source = damage(bDamageKilledTarget=False, bAliveAfterDamage=True, Character=8, EventInstigatorPawn=14,
                    DamagerPlayerState=12, KillCreditPlayerState=0)
    payloads = {row["field_name"].partition(".")[2]: (row["raw_bits"], row["bit_count"]) for row in source}
    for h in range(2, 29):
        if h == 12:
            elements = []
            for index, component in enumerate((200, 202, 204)):
                values = (component, 0.0, -55.0 if component == 204 else 0.0, True)
                bits = (ref(component), packed("f", values[1]), packed("f", values[2]), (b"\1", 1))
                elements.append((index, list(enumerate(bits, 13))))
                if point:
                    for j, (raw, value) in enumerate(zip(bits, values, strict=True), 13):
                        name = f"{fn}.LifeChangeEvents[{index}].{declared[j][0]}"
                        rows.append(field(name, 400, 2, value, group=GAME + CACHE, handle=slot, bits=raw))
            rows.append(item(h, delta(*elements)))
        elif h < 12 or h >= 18:
            rows.append(item(h, payloads[declared[h][0]], 0 if h == 9 else None))
    if point:
        normal = packed("3H", 32768, 32768, 65535)
        zero = Window().put(1, 6).put(1, 1).put(0, 3).done()
        extras = (("DamagedComponent", 2379407311, ref(204)),
                  ("DamagedBone", 1332101232, Window().put(1, 1).packed(0).done()),
                  ("bIsWallPenetration", 1549288933, (b"\0", 1)), ("FalloffMultiplier", 3118737266, packed("f", 1.0)),
                  ("DamageDirection", 769922031, normal), ("DamageImpactLocation", 2012592955, zero),
                  ("DamageImpactNormal", 1032227941, normal), ("DamageImpactBoneRelativeLocation", 597768394, zero))
        for h, (name, crc, bits) in enumerate(extras, 29):
            declared[h] = name, crc
            rows.append(item(h, bits))
    return rows, {GAME + CACHE: {slot: (fn, checksum)}, GAME_BASE + fn: declared}
