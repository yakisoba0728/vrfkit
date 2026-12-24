"""Measured argument slots for the three temporary-death broadcasts."""
from __future__ import annotations

from force_damage import LATE, MIDDLE
from life_calls import BASE
from wire_bits import WireError

OLD = "MulticastReceivePlayerTemporaryDeathEvent"
DIRECT, POINT = OLD + "_Base", OLD + "_Point"
ROUTES = {OLD: (21, 2571340157), DIRECT: (21, 3867273617), POINT: (22, 2563080754)}
LEGACY = {"11.07", "11.08", "11.09"}
COMMON = {"11.10", "11.11", "12.00", "12.01", "12.02", "12.03", "12.04", "12.05", "12.08", "12.09"} | MIDDLE | LATE
OBSERVED = {OLD: LEGACY, DIRECT: COMMON, POINT: COMMON - {"13.09"} | {"12.07"}}
START = (("DamagerPlayer", 2447358772), ("DownedPlayer", 3199165706))
END = (("EquippableUsed", 2818282164), ("bRecoversInstantly", 1664494080))
RESPONSE = ("DamageResponse", 3137896242)
# Checksums in Base, Point order. The embedded damage fields have different
# checksums from the later MulticastNotifyDamage call on the victim.
DAMAGE = (
    ("DamageTaken", 3281004884, 3904310203), ("DamageDealt", 1516505809, 1900226622),
    ("bDamageKilledTarget", 1226552024, 1588331396), ("bAliveAfterDamage", 3298600550, 2307359271),
    ("EventInstigator", 3076962444, 1742375094), ("DamageCauser", 1657517619, 723458155),
    ("DamageOrigin", 3682093735, 1546568306), ("EquippableUsed", 1070392732, 1769298539),
    ("DamageIconOverride", 3933280800, 986524186), ("DamageType", 1411140930, 898474624),
    ("LifeChangeEvents", 3810534704, 1586954979), ("ChangedComponent", 3104845624, 2985638132),
    ("LifeResult", 3993067715, 2384793873), ("DeltaLife", 3252486140, 1890135745),
    ("bAliveAfterChange", 3294617829, 592661714), None,
    ("EventInstigatorPawn", 2042618850, 674965792), ("DamagerPlayerState", 669335187, 1254512973),
    ("KillCreditPlayerState", 771001449, 3905959680), ("RegionalDamage", 1114084337, 603356211),
    ("Character", 1155084058, 3028785070), ("NetTimestamp", 2019867100, 3162899581),
    ("RespawnNumber", 1148305278, 2355182490), ("LifeChangeEventIndex", 2655815076, 1619481474),
    ("VictimRespawnNumber", 4090486400, 2665432837), ("bEquippableUsedZoomed", 3146958877, 3927311071),
    ("bEquippableUsedInFocusMode", 2028869867, 777496348),
)
EXTRA = (
    ("DamagedComponent", 2379407311), ("DamagedBone", 1332101232), ("bIsWallPenetration", 1549288933),
    ("FalloffMultiplier", 3118737266), ("DamageDirection", 769922031), ("DamageImpactLocation", 2012592955),
    ("DamageImpactNormal", 1032227941), ("DamageImpactBoneRelativeLocation", 597768394),
)


def fields(version, fn, declared):
    if version not in OBSERVED.get(fn, ()):
        raise WireError("down_scope")
    args = list(START)
    parent = None
    if fn == OLD:
        args.append(RESPONSE)
    else:
        for item in DAMAGE:
            if not item:
                args.append(None)
                continue
            name, base, point = item
            if ((name == "DamageIconOverride" and version not in LATE)
                    or (name == "KillCreditPlayerState" and version not in MIDDLE | LATE)):
                continue
            if name == "LifeChangeEvents":
                parent = len(args)
            args.append((name, point if fn == POINT else base))
        if fn == POINT:
            args.extend(EXTRA)
    args.extend(END)
    params = declared.get(BASE + fn, {})
    valid, needed = {}, {"DownedPlayer"}
    for slot, pair in enumerate(args):
        if not pair or (parent and parent < slot <= parent+4):
            continue
        if fn != OLD and 2 <= slot < len(args)-2 and slot != parent:
            needed.add(pair[0])
        # The *outer* EquippableUsed can be omitted when the inner
        # response explicitly transmits zero. Never key this by name alone.
        key = "outer_equippable" if pair == END[0] else pair[0]
        if params.get(slot) == pair and (slot != parent or all(
                params.get(j) == args[j] for j in range(parent+1, parent+5))):
            valid[(fn+"."+pair[0], pair[1])] = slot, key
    return valid, needed
