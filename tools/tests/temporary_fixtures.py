"""Synthetic legacy and two nested game-state temporary-death signatures."""
from __future__ import annotations

import struct

from life_fixtures import BASE, BUILD, CNC, actor, roster, rows
from wire_fixtures import BitWriter, array, packed

OLD = "MulticastReceivePlayerTemporaryDeathEvent"
POINT, DIRECT = OLD+"_Point", OLD+"_Base"
PLAYER = (("DamagerPlayer", 2447358772), ("DownedPlayer", 3199165706))
FINAL = ("EquippableUsed", 2818282164)
INSTANT = ("bRecoversInstantly", 1664494080)
HEAD = (
    ("DamageTaken", 3904310203, 3281004884), ("DamageDealt", 1900226622, 1516505809),
    ("bDamageKilledTarget", 1588331396, 1226552024), ("bAliveAfterDamage", 2307359271, 3298600550),
    ("EventInstigator", 1742375094, 3076962444), ("DamageCauser", 723458155, 1657517619),
    ("DamageOrigin", 1546568306, 3682093735), ("EquippableUsed", 1769298539, 1070392732),
    ("DamageIconOverride", 986524186, 3933280800), ("DamageType", 898474624, 1411140930),
    ("LifeChangeEvents", 1586954979, 3810534704),
    ("ChangedComponent", 2985638132, 3104845624), ("LifeResult", 2384793873, 3993067715),
    ("DeltaLife", 1890135745, 3252486140), ("bAliveAfterChange", 592661714, 3294617829), None,
    ("EventInstigatorPawn", 674965792, 2042618850), ("DamagerPlayerState", 1254512973, 669335187),
    ("KillCreditPlayerState", 3905959680, 771001449), ("RegionalDamage", 603356211, 1114084337),
    ("Character", 3028785070, 1155084058), ("NetTimestamp", 3162899581, 2019867100),
    ("RespawnNumber", 2355182490, 1148305278), ("LifeChangeEventIndex", 1619481474, 2655815076),
    ("VictimRespawnNumber", 2665432837, 4090486400), ("bEquippableUsedZoomed", 3927311071, 3146958877),
    ("bEquippableUsedInFocusMode", 777496348, 2028869867),
)
POINT_FIELDS = (
    ("DamagedComponent", 2379407311), ("DamagedBone", 1332101232), ("bIsWallPenetration", 1549288933),
    ("FalloffMultiplier", 3118737266), ("DamageDirection", 769922031), ("DamageImpactLocation", 2012592955),
    ("DamageImpactNormal", 1032227941), ("DamageImpactBoneRelativeLocation", 597768394),
)
HANDLE = {OLD: (21, 2571340157), DIRECT: (21, 3867273617), POINT: (22, 2563080754)}


def fixture(fn=POINT, build=BUILD, *, agent="Phoenix", old_credit=False, late=False):
    r = roster(build, agent=agent)
    r.actors.opens[17202] = dict(actor(17202, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C", 8),
                                  physical_row_ordinal=5)
    r.registry.update({500: ("ShieldDamageSection", 300), 502: ("HealthDamageSection", 300),
                       17200: ("AttachedDamageSection", 17202)})
    if fn == OLD:
        ordered = [*PLAYER, ("DamageResponse", 3137896242), FINAL, INSTANT]
    else:
        ordered = list(PLAYER)
        for entry in HEAD:
            if entry is None:
                ordered.append(None)
            else:
                key, a, b = entry
                if (not late and key == "DamageIconOverride") or (old_credit and key == "KillCreditPlayerState"):
                    continue
                ordered.append((key, a if fn == POINT else b))
        if fn == POINT:
            ordered.extend(POINT_FIELDS)
        ordered.extend([FINAL, INSTANT])
    h, crc = HANDLE[fn]
    r.declared[CNC][h] = fn, crc
    r.declared[BASE+fn] = {j: item for j, item in enumerate(ordered) if item}
    return r


def vector(n, xyz):
    data = BitWriter().write(n, 6).write(1, 1)
    for x in xyz:
        data.write(x, n)
    return data.to_bytes()


def _items(h, *, health=100., attached=True):
    parts = [(500, 0., 0.)]
    if attached:
        parts.append((17200, 0., -10.))
    parts.append((502, health, -20. if attached else -30.))
    result = []
    for j, (who, life, delta) in enumerate(parts):
        raw = packed(who)
        result.append((j, [(h+1, len(raw)*8, raw), (h+2, 32, struct.pack("<f", life)),
                           (h+3, 32, struct.pack("<f", delta)), (h+4, 1, b"\1")]))
    return result


def make(r, fn=POINT, damage=True, instant=True, gun=880, *, first=25, attached=True):
    slot = r.declared[BASE+fn]
    values = {}
    h = HANDLE[fn][0]
    children = []
    for j, (key, crc) in slot.items():
        typed = {}
        if (key, crc) == INSTANT:
            if not instant:
                continue
            raw, w = b"\1", 1
            typed = {"value_bool": True}
        elif j in (0, 1) or (key, crc) == FINAL:
            if j != 1 and (not damage or (j > 1 and not gun)):
                continue
            value = {0: 10, 1: 140}.get(j, gun)
            raw, w = packed(value), 8*len(packed(value))
            typed = {"value_i64": value}
        elif key == "DamageResponse":
            if not damage:
                continue
            raw, w = b"\0", 8
        elif key == "LifeChangeEvents":
            if not damage:
                continue
            entries = _items(j, health=100. if instant else 0., attached=attached)
            raw, w = array(entries)
            if fn == POINT and j == 12:
                for index, fields in entries:
                    for k, (leaf, width, data) in enumerate(fields):
                        col, value = [("value_i64", 500 if index == 0 else 17200 if index == 1 else 502),
                                      ("value_f64", None), ("value_f64", None), ("value_bool", True)][k]
                        if col == "value_f64":
                            value = struct.unpack("<f", data)[0]
                        name = f"{fn}.LifeChangeEvents[{index}].{slot[leaf][0]}"
                        children.append((name, width, data, col, value))
        elif key in ("ChangedComponent", "LifeResult", "DeltaLife", "bAliveAfterChange"):
            continue
        elif key.startswith("b"):
            raw, w = bytes([key == "bAliveAfterDamage"]), 1
        elif key in ("DamageTaken", "DamageDealt", "NetTimestamp", "FalloffMultiplier"):
            v = {"NetTimestamp": 1.5 if damage else -3.4028234663852886e38, "FalloffMultiplier": .75}
            raw, w = struct.pack("<f", v.get(key, 30. if damage else 0.)), 32
        elif key in ("RespawnNumber", "VictimRespawnNumber", "LifeChangeEventIndex"):
            raw, w = struct.pack("<i", 2 if damage else -int(key == "RespawnNumber")), 32
        elif key == "DamageOrigin":
            raw, w = vector(12, (1100, 4, -15)) if damage else vector(46, (0, 1 << 44, 0))
        elif key == "RegionalDamage":
            raw, w = bytes([1 if fn == POINT else 5]), 8
        elif key == "DamagedBone":
            raw, w = b"\1\0", 9
        elif key in ("DamageDirection", "DamageImpactNormal"):
            raw, w = struct.pack("<HHH", 32768, 16807, 39216), 48
        elif key in ("DamageImpactLocation", "DamageImpactBoneRelativeLocation"):
            raw, w = vector(8, (-80, 4, 1))
        else:
            n = {"EventInstigator": 16, "DamageCauser": 16784, "EquippableUsed": gun,
                 "DamageType": 115, "EventInstigatorPawn": 80, "DamagerPlayerState": 10,
                 "Character": 300, "DamagedComponent": 500}.get(key, 0) if damage else 0
            raw, w = packed(n), len(packed(n))*8
            if key == "EquippableUsed":
                typed = {"value_i64": n}
        values[j] = raw, w, typed
    out = rows(fn, h, slot, values, first=first)
    if not children:
        return out
    expanded = []
    for _, q in out:
        if q["field_name"] == fn+".LifeChangeEvents":
            for name, width, data, col, value in children:
                expanded.append(dict(q, field_name=name, bit_count=width, raw_bits=data,
                                     compatible_checksum=None, **{col: value}))
        expanded.append(q)
    return list(enumerate(expanded, first))
