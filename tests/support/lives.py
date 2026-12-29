"""Independent reset and revival RPCs with two movement samples in one millisecond."""
from .evidence import field, packed, ref
from .match import CACHE, GAME, PAWN, PHASES, actor, basic_export, observed, snapshot

RESET = "MulticastResetForRespawn"
RAISE = "MulticastReceivePlayerResurrectEvent"
DOWN = "MulticastReceivePlayerTemporaryDeathEvent_Base"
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
    from .evidence import Window
    from .combat import DAMAGE

    checks = (3281004884, 1516505809, 1226552024, 3298600550, 3076962444, 1657517619, 3682093735, 1070392732,
              3933280800, 1411140930, 3810534704, 3104845624, 3993067715, 3252486140, 3294617829, None, 2042618850,
              669335187, 771001449, 1114084337, 1155084058, 2019867100, 1148305278, 2655815076, 4090486400,
              3146958877, 2028869867)
    declared = {i + 2: (DAMAGE[i][0], crc) for i, crc in enumerate(checks) if crc is not None}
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
