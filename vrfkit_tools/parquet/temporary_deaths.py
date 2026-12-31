"""Temporary deaths carry a second damage packet with independent checksums.

In particular, the outer weapon reference and its inner namesake are
distinguished by their declaration and checksum, even on the same call.
"""
from __future__ import annotations

import math
import struct

from ..wire import ExactBits, WireError, same_coordinates
from . import damage_arrays as arrays, damage_calls as damage
from .equippable_table import ARMOR_BY_PATH
from .export_scan import RELEASE_PREFIX
from .inventory_slots import reference, row_reference
from .life_stream import DOWN, GAME_BASE, player, route
from .parameters import checked_vector, small
from .respawns import typed
from .table_delta import check_json, edits_value

DIRECT, POINT = DOWN + "_Base", DOWN + "_Point"
ROUTES = {DOWN: (21, 2571340157), DIRECT: (21, 3867273617), POINT: (22, 2563080754)}
LATE = {"13.10", "13.11", "china-13.11"}
MIDDLE = {"13.01", "13.02", "13.04", "13.05", "13.06", "13.08", "13.09"}
COMMON = set("11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.08 12.09".split()) | LATE | MIDDLE
BUILDS = {DOWN: {"11.07", "11.08", "11.09"}, DIRECT: COMMON, POINT: (COMMON - {"13.09"}) | {"12.07"}}
# Entries use the corresponding damage name in slot order. The two CRC
# sequences here are from the temporary-death declarations only.
PREFIX = (("DamagerPlayer", 2447358772), ("DownedPlayer", 3199165706))
SUFFIX = (("EquippableUsed", 2818282164), ("bRecoversInstantly", 1664494080))
INNER = tuple(key for key, *_ in damage._PRE) + (arrays.LIFE, *arrays.LIFE_KEYS, None) + tuple(
    key for key, *_ in damage._POST)
CRCS = {
    DIRECT: (3281004884, 1516505809, 1226552024, 3298600550, 3076962444, 1657517619, 3682093735,
             1070392732, 3933280800, 1411140930, 3810534704, 3104845624, 3993067715, 3252486140,
             3294617829, None, 2042618850, 669335187, 771001449, 1114084337, 1155084058, 2019867100,
             1148305278, 2655815076, 4090486400, 3146958877, 2028869867),
    POINT: (3904310203, 1900226622, 1588331396, 2307359271, 1742375094, 723458155, 1546568306,
            1769298539, 986524186, 898474624, 1586954979, 2985638132, 2384793873, 1890135745,
            592661714, None, 674965792, 1254512973, 3905959680, 603356211, 3028785070, 3162899581,
            2355182490, 1619481474, 2665432837, 3927311071, 777496348),
}
POINT_CRC = (2379407311, 1332101232, 1549288933, 3118737266, 769922031, 2012592955, 1032227941, 597768394)
EMPTY = dict.fromkeys([k for k in INNER if k and k not in (*arrays.LIFE_KEYS, arrays.LIFE)], 0)
EMPTY.update(DamageOrigin=None, bAliveAfterDamage=True, RegionalDamage=5, NetTimestamp=-3.4028234663852886e38,
             RespawnNumber=-1)


def signature(declarations, version, fn):
    if version not in BUILDS[fn]:
        raise WireError("down_scope")
    items = list(PREFIX)
    if fn == DOWN:
        items.append(("DamageResponse", 3137896242))
    else:
        items.extend((name, crc) for name, crc in zip(INNER, CRCS[fn], strict=True)
                     if (name != "DamageIconOverride" or version in LATE)
                     and (name != "KillCreditPlayerState" or version in MIDDLE | LATE))
        if fn == POINT:
            items.extend((name, crc) for (name, _), crc in zip(damage._POINT, POINT_CRC, strict=True))
    items.extend(SUFFIX)
    declared = declarations.get(GAME_BASE + fn, {})
    needed, valid = {"DownedPlayer"}, {}
    for i, pair in enumerate(items):
        name, crc = pair
        if not name or name in arrays.LIFE_KEYS:
            continue
        if 2 <= i < len(items) - 2 and fn != DOWN and name != arrays.LIFE:
            needed.add(name)
        if declared.get(i) != pair:
            continue
        if name == arrays.LIFE and any(declared.get(k) != items[k] for k in range(i + 1, i + 5)):
            continue
        valid[fn + "." + name, crc] = i, "outer_equippable" if pair == SUFFIX[0] else name
    return valid, needed


def _changes(row, fn, h, version, children):
    if fn == DIRECT and version not in {"13.01", "13.04", "13.05", "13.11"}:
        raise WireError("down_array_scope")
    if fn == POINT and version in LATE:
        result = arrays.life(row, fn, h, arrays.LIFE_KEYS, children)
    else:
        if children:
            raise WireError("down_unexpected_children")
        result = []
        for cells in arrays._items(row, h, arrays.LIFE_KEYS):
            comp, life, delta, alive = cells.values()
            if comp[1] not in (16, 24) or (life[1], delta[1], alive[1]) != (32, 32, 1):
                raise WireError("down_section_width")
            result.append(dict(ChangedComponent=reference(*comp), LifeResult=struct.unpack("<f", life[0])[0],
                               DeltaLife=struct.unpack("<f", delta[0])[0], bAliveAfterChange=alive[0] == b"\1"))
    if len(result) != 3 and not (fn == POINT and len(result) == 2
                                  and version in {"11.11", "13.01", "13.02", "13.04", "13.05", "13.11"}):
        raise WireError("down_section_count")
    for entry in result:
        guid, life, delta = entry["ChangedComponent"], entry["LifeResult"], entry["DeltaLife"]
        if (not 128 <= guid < 1 << 21 or guid & 1 or not entry["bAliveAfterChange"]
                or not math.isfinite(life) or not math.isfinite(delta) or life < 0 or delta > 0):
            raise WireError("down_section_value")
    if result[-1]["LifeResult"] not in (0, 100) or result[-1]["DeltaLife"] >= 0:
        raise WireError("down_health")

    # Both call shapes can carry a parent companion. Compare it with the
    # decoded sections, including the physical member handles and float signs.
    def companion():
        cells = ((index, slot, name, section[name]) for index, section in enumerate(result)
                 for slot, name in enumerate(arrays.LIFE_KEYS, h + 1))
        return edits_value(len(result), cells)

    check_json(row, companion, "report_columns")
    return result


def _sections(roster, row, target, changes):
    roles, result = set(), []
    for entry in changes:
        guid = entry["ChangedComponent"]
        name, owner = roster.registry.get(guid, (None, None))
        if name in roles:
            raise WireError("down_duplicate_section")
        roles.add(name)
        item = dict(component_net_guid=guid, path=name, outer_net_guid=owner)
        if name == "AttachedDamageSection":
            armor = roster.actors.at(owner, row)
            if not armor or owner & 1 or armor["class_path"] not in ARMOR_BY_PATH:
                raise WireError("down_armor")
            item.update(armor_path=armor["class_path"], armor_open_ordinal=armor["physical_row_ordinal"])
        elif name not in ("ShieldDamageSection", "HealthDamageSection") or owner != target:
            raise WireError("down_target_section")
        result.append(item)
    if "ShieldDamageSection" not in roles or result[-1]["path"] != "HealthDamageSection":
        raise WireError("down_section_order")
    return result


def _arguments(roster, run, fn, version):
    route_by_key, needed = signature(roster.declared, version, fn)
    start, first = run[0]
    args, pending, last = {}, [], -1
    for n, (i, row) in enumerate(run, start):
        if n != i or not same_coordinates(row, first):
            raise WireError("down_coordinates")
        name = row["field_name"] or ""
        if name.startswith(fn + "." + arrays.LIFE + "["):
            pending.append(row)
            continue
        slot, key = route_by_key.get((name, row["compatible_checksum"]), (-1, None))
        if slot <= last or pending and key != arrays.LIFE:
            raise WireError("down_parameter")
        if key == arrays.LIFE:
            args[key] = _changes(row, fn, slot, version, pending)
            pending.clear()
        else:
            args[key] = row
        last = slot
    if pending or not needed <= args.keys():
        raise WireError("down_missing")
    return args


def _placeholder(row):
    reader = ExactBits(row["raw_bits"], row["bit_count"])
    width = reader.read(6)
    if width not in (1, 8, 15, 18, 21, 23, 24, *range(27, 47)) or not reader.read(1) or reader.read(width):
        raise WireError("down_origin")
    sign = 1 << (width - 1)
    y = (reader.read(width) ^ sign) - sign
    if reader.read(width) or 1 + (y if y >= 0 else ~y).bit_length() != width or width == 1 and y:
        raise WireError("down_origin")
    reader.finish()
    reader.check_padding("down_padding")
    checked_vector(row, (0., y / 100, 0.))
    return width


def _inner(roster, first, args, result):
    dealer, fn = result["dealer"], result["function"]
    values = result["damage"] = {}
    for name, row in args.items():
        if name == arrays.LIFE:
            values[name] = row
            continue
        # The original weapon column is required. The per-type readers below
        # compare any other populated column with its exact wire value.
        if name == "EquippableUsed":
            typed(row, "value_i64")
        if name == "DamageOrigin" and not dealer:
            result["unlocated_origin_bits_per_axis"] = _placeholder(row)
            values[name] = None
        else:
            values[name] = damage.read_value(row, name)
    if not dealer:
        expected = {k: v for k, v in EMPTY.items() if k not in ("DamageIconOverride", "KillCreditPlayerState") or k in values}
        if fn != DIRECT or result["equippable_net_guid"] or not result["recovers_instantly"] or values != expected:
            raise WireError("down_placeholder")
        return
    target = result["target"]["character_net_guid"]
    if (values["Character"] != target or values["EventInstigatorPawn"] != dealer["character_net_guid"]
            or values["DamagerPlayerState"] != dealer["player_state_net_guid"]):
        raise WireError("down_participants")
    if (values.get("KillCreditPlayerState") or values["EquippableUsed"] != (result["equippable_net_guid"] or 0)
            or values["bDamageKilledTarget"] or not values["bAliveAfterDamage"] or arrays.LIFE not in values
            or values["RespawnNumber"] != values["VictimRespawnNumber"] or values["RespawnNumber"] < 0
            or min(values[k] for k in ("LifeChangeEventIndex", "NetTimestamp", "DamageTaken", "DamageDealt")) <= 0):
        raise WireError("down_damage")
    if fn == POINT and not -1 <= min(values["DamageDirection"]) < 1:
        raise WireError("down_direction")
    changes = values[arrays.LIFE]
    residual = values["DamageTaken"] + sum(r["DeltaLife"] for r in changes)
    if abs(residual) > 1e-5 or bool(result["recovers_instantly"]) != (changes[-1]["LifeResult"] == 100):
        raise WireError("down_life")
    result.update(life_residual=residual, sections=_sections(roster, first, target, changes))


def read(roster, run, fn):
    if fn not in ROUTES:
        raise WireError("down_route")
    i, row = run[0]
    opened = route(roster, row, fn, *ROUTES[fn])
    args = _arguments(roster, run, fn, roster.build.removeprefix(RELEASE_PREFIX))
    target = player(roster, row, i, args.pop("DownedPlayer"))
    attacker = args.pop("DamagerPlayer", None)
    dealer = player(roster, row, i, attacker) if attacker else None
    weapon, recovery = args.pop("outer_equippable", None), args.pop("bRecoversInstantly", None)
    item = None
    if weapon:
        typed(weapon, "value_i64")
        item = row_reference(weapon)
        if not item or item & 1 or weapon["bit_count"] not in (16, 24):
            raise WireError("down_equippable")
    if recovery:
        typed(recovery, "value_bool")
        if not small(recovery, 1, boolean=True):
            raise WireError("down_instant")
    result = dict(function=fn, game_open_ordinal=opened, target=target, dealer=dealer, equippable_net_guid=item,
                  recovers_instantly=True if recovery else None, damage=None, legacy_response_byte=None,
                  life_residual=None, sections=None, unlocated_origin_bits_per_axis=None)
    if fn == DOWN:
        response = args.get("DamageResponse")
        if not recovery or bool(dealer) != bool(response) or bool(response) != bool(item):
            raise WireError("down_legacy")
        if response:
            if response["bit_count"] != 8 or response["raw_bits"] != b"\0" or small(response, 8):
                raise WireError("down_response")
            result["legacy_response_byte"] = 0
    else:
        _inner(roster, row, args, result)
    return result
