"""Decode complete main-stream damage calls and their parameter arrays.

Every top-level name, checksum, slot and physical position is checked.
Children of LifeChangeEvents precede the parent. A missing array is
different from a transmitted one containing a null ChangedComponent.
"""
from __future__ import annotations

import struct

from continuous_effects import PREFIX, class_package, split_calls
import continuous_values as payload
import damage_arrays as arrays
from extract_section_observations import array_layout
from force_damage import BASE, CALLS, CHECKS, CNC, DIRECT, ID, KEYS, LATE, MIDDLE, POINT, POSITIONS
from inventory_slots import BUILDS, reference
from wire_bits import ExactBits, WireError

# Additional scalar slots beyond force_damage's witnesses. The suffix starting
# at KillsForKiller has the same checksums on both routes.
BOTH = (
    ("EventInstigator", 3181839897, 1154088297),
    ("DamageOrigin", 3533997598, 1801693496),
    ("DamageIconOverride", 3769672885, 434003909),
    ("DamageType", 4169273793, 2026678879),
    ("DamagerPlayerState", 2682914242, 2156436059),
    ("KillCreditPlayerState", 2211868506, 2653195176),
    ("RegionalDamage", 4009348978, 1857516780),
    ("LifeChangeEventIndex", 3084601965, 3814972267),
    ("bEquippableUsedZoomed", 1364725577, 105352998),
    ("bEquippableUsedInFocusMode", 2201769827, 4176443325),
)
POINT_ONLY = {
    0: ("DamagedComponent", 187630108), 1: ("DamagedBone", 2979173670),
    3: ("FalloffMultiplier", 4122399917), 4: ("DamageDirection", 1928409662),
    5: ("DamageImpactLocation", 1759610743), 6: ("DamageImpactNormal", 3521208826),
    7: ("DamageImpactBoneRelativeLocation", 602636452),
}
TAIL = (
    ("KillsForKiller", 2119060437), ("KillsForVictim", 2146627669),
    ("DeathAnimMontage", 106995534), ("DeathMontageEffectOverride", 1712763745),
    ("DeathMontageEffectOverrideContext", 2397897524), ("DeathMontageEffectOverrideIsQueued", 2973509700),
)
TYPES = {"value_i64": int, "value_f64": float, "value_bool": bool, "value_str": str}
POST_DEATH = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
WORLD_SMOKE = "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C"
SMOKE_DAMAGE = {
    "13.01": {"/Game/Characters/Cashew/S0/Ability_E/DmgType_Cashew_E_Missile",
              "/Game/Characters/Cashew/S0/Ability_Q/DmgType_Cashew_Q_ShellShockGrenade"},
    "13.02": {"/Game/Characters/Grenadier/S0/Ability_Q/DmgType_Grenadier_StickyGrenade",
              "/Game/Characters/Cashew/S0/Ability_E/DmgType_Cashew_E_Missile"},
}


def grouped(fields):
    return split_calls(fields, {fn + ".DamageTaken" for fn in CALLS})


def _signature(fn, build, version, params):
    late = version in LATE
    credit = late or version in MIDDLE
    positions = POSITIONS[int(credit) + int(late)]
    slots = {h: (k, crc) for h, k, crc in zip(positions, KEYS, CHECKS[fn])}
    life, members, checksums = array_layout(fn, build)
    slots[life] = arrays.LIFE, checksums[life]
    # The icon precedes DamageType. KillCreditPlayerState follows DamagerPlayerState.
    post = life + 6
    extra = (4, 6, 8 if late else None, life - 1, post + 1, post + 2 if credit else None,
             post + 2 + credit, post + 6 + credit, post + 8 + credit, post + 9 + credit)
    for h, (key, point, direct) in zip(extra, BOTH):
        if h is not None:
            slots[h] = key, point if fn == POINT else direct
    start = post + 10 + credit
    if fn == POINT:
        slots.update({start + h: pair for h, pair in POINT_ONLY.items()})
        start += 8
    assisters = arrays.members(version)
    slots[start] = arrays.ASSISTS, 785905880
    slots.update(enumerate(TAIL, start + len(assisters) + 2))
    needed = {name for name, _ in slots.values()} - {arrays.ASSISTS, arrays.LIFE}
    nested = {life: [(key, checksums[h]) for h, key in members.items()], start: assisters}
    valid = {fn + "." + key: (h, key, crc) for h, (key, crc) in slots.items()
             if params.get(h) == (key, crc)
             and all(params.get(h + i) == pair for i, pair in enumerate(nested.get(h, ()), 1))}
    return valid, needed, tuple(members.values())


def check_column(row, expected):
    for column, kind in TYPES.items():
        if row[column] is not None and (column != expected or type(row[column]) is not kind):
            raise WireError("damage_typed_column")


def _vector(row, key):
    raw, width = row["raw_bits"], row["bit_count"]
    bits = ExactBits(raw, width)
    if key in ("DamageDirection", "DamageImpactNormal"):
        if width != 48:
            raise WireError("damage_normal_width")
        values = struct.unpack("<HHH", raw)
        # Direction has a measured saturated form. Verify it against
        # the entire Point call once the later impact fields are known.
        if key == "DamageImpactNormal" and 0 in values:
            raise WireError("damage_normal_range")
        return payload.checked_vector(row, tuple((v - 32768) / 32767 for v in values))
    n = bits.read(6)
    if (not 1 <= n <= 32 or not bits.read(1) or width != 7 + 3 * n
            or (width % 8 and raw[-1] >> (width % 8))):
        raise WireError("damage_vector_width")
    scale = 100 if key == "DamageOrigin" else 1
    sign = 1 << (n - 1)
    xyz = tuple(((bits.read(n) ^ sign) - sign) / scale for _ in range(3))
    return payload.checked_vector(row, xyz)


def _smoke_direction(version, path, params, registry):
    """All three components saturate, including the all-positive corner."""
    if (path != WORLD_SMOKE or params["Character"] or params["DamagedComponent"]
            or params["DamagedBone"] != "0" or params["RegionalDamage"] != 5 or params["bIsWallPenetration"]
            or any(params["DamageImpactLocation"]) or any(params["DamageImpactNormal"])
            or any(params["DamageImpactBoneRelativeLocation"])):
        return False
    _, package = class_package(registry, params["DamageType"])
    origin = params["DamageOrigin"]
    # Each direction component is at the endpoint with the origin's sign.
    return (package in SMOKE_DAMAGE.get(version, ()) and all(abs(x) > 1 for x in origin)
            and params["DamageDirection"] == tuple(1. if x > 0 else -32768 / 32767 for x in origin))


def read_value(row, key):
    """Read one scalar from a verified damage, heal, decay or section call."""
    if key.startswith("b") or key == "DeathMontageEffectOverrideIsQueued":
        check_column(row, "value_bool")
        return bool(payload.small(row, 1, "value_bool"))
    if key in ("DamageTaken", "DamageDealt", "NetTimestamp", "FalloffMultiplier", "HealTaken", "DecayApplied"):
        check_column(row, "value_f64")
        return payload.scalar(row, "<f", "value_f64")
    if key == "DamagedBone":
        check_column(row, "value_str")
        return payload.name(row, numbered=True)
    if key in ("DamageOrigin", "DamageDirection", "DamageImpactLocation", "DamageImpactNormal",
               "DamageImpactBoneRelativeLocation"):
        check_column(row, "value_str")
        return _vector(row, key)
    check_column(row, "value_i64")
    if key in ("RespawnNumber", "VictimRespawnNumber", "LifeChangeEventIndex", "KillsForKiller", "KillsForVictim"):
        return payload.scalar(row, "<i", "value_i64")
    if key == "RegionalDamage":
        return payload.small(row, 8, "value_i64")
    value = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
    if key == "DamageIconOverride" and value:
        raise WireError("damage_icon")
    return value


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.version = build.removeprefix(PREFIX)
        self.signatures = {fn: _signature(fn, build, self.version, declared.get(BASE + ":" + fn, {}))
                           for fn in CALLS}

    def _route(self, first):
        fn = (first["field_name"] or "").partition(".")[0]
        h = first["handle"]
        if (fn not in CALLS or first["group_path"] != CNC or h != CALLS[fn][0]
                or self.declared.get(CNC, {}).get(h) != (fn, CALLS[fn][1])):
            raise WireError("damage_route")
        actor, obj = first["actor_net_guid"], first["object_net_guid"]
        opening = self.actors.at(actor, first)
        label, owner = self.registry.get(obj, (None, None))
        if (not opening or opening["channel_index"] != first["channel_index"] or not obj
                or actor % 2 != obj % 2 or owner != actor or label not in ("Damageable", "DamageHandlerComponent")):
            raise WireError("damage_source")
        return fn, opening["class_path"]

    def decode(self, rows):
        if self.build not in BUILDS or self.version in {"12.10", "12.11", "13.00"} or not rows:
            raise WireError("damage_scope")
        start, first = rows[0]
        fn, path = self._route(first)
        valid, needed, members = self.signatures[fn]
        last, out, children = -1, {}, []
        for offset, (index, r) in enumerate(rows):
            if index != start + offset or any(first[c] != r[c] for c in ID):
                raise WireError("damage_coordinates")
            name = r["field_name"] or ""
            if name.startswith(fn + ".LifeChangeEvents["):
                children.append(r)
                continue
            slot, key, crc = valid.get(name, (-1, None, None))
            if slot <= last or r["compatible_checksum"] != crc or (children and key != arrays.LIFE):
                raise WireError("damage_parameter")
            last = slot
            if key == arrays.LIFE:
                check_column(r, None)
                out[key] = arrays.life(r, fn, slot, members, children)
                children = []
            elif key == arrays.ASSISTS:
                check_column(r, None)
                out[key] = arrays.assists(r, fn, self.version, slot, self.declared, self.registry, self.actors)
            else:
                out[key] = read_value(r, key)
        if children or not needed <= out.keys():
            raise WireError("damage_missing")
        if fn == POINT:
            # A single 65535 is ordinary for an axis-aligned ray. Three
            # together require the same evidence as the low endpoint.
            low = min(out["DamageDirection"])
            if (low < -1 or low == 1) and not _smoke_direction(self.version, path, out, self.registry):
                raise WireError("damage_normal_range")
        # The post-death actor sends both zero-damage Base calls and
        # Point hits with positive DamageDealt but no damage taken.
        if arrays.LIFE not in out and (path != POST_DEATH or out["DamageTaken"] != 0
                                      or out["Character"] != first["actor_net_guid"]):
            raise WireError("damage_missing_life")
        return out
