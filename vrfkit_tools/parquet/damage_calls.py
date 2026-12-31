"""Damage RPC decoding with separately checked Point and Base signatures."""
from __future__ import annotations

import struct
from dataclasses import dataclass
from functools import lru_cache

from ..wire import ExactBits, WireError, check_typed_column, same_coordinates
from . import damage_arrays as arrays
from .combat_abilities import check_array
from .export_scan import RELEASE_PREFIX, SAMPLED_26
from .final_tail import check_assists
from .parameters import checked_vector, class_package, fname, ref, scalar, small, split_calls

BASE = "/Script/ShooterGame.DamageableComponent"
CNC = BASE + "_ClassNetCache"
POINT, DIRECT = ("MulticastNotifyDamage_" + suffix for suffix in ("Point", "Base"))
CALLS = {POINT: (1, 457657198), DIRECT: (0, 3601293819)}
POST_DEATH = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
WORLD_SMOKE = "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C"
# Rows are in parameter order. A slot shift can affect the tail without changing its identities.
_PRE = (
    ("DamageTaken", 373546733, 2316259323), ("DamageDealt", 2411199848, 335244414),
    ("bDamageKilledTarget", 1627280815, 1228896670), ("bAliveAfterDamage", 3523006155, 1964615831),
    ("EventInstigator", 3181839897, 1154088297), ("DamageCauser", 3250755477, 2455349017),
    ("DamageOrigin", 3533997598, 1801693496), ("EquippableUsed", 3290343956, 3217918666),
    ("DamageIconOverride", 3769672885, 434003909), ("DamageType", 4169273793, 2026678879),
)
_POST = (
    ("EventInstigatorPawn", 2473927862, 3295323353), ("DamagerPlayerState", 2682914242, 2156436059),
    ("KillCreditPlayerState", 2211868506, 2653195176), ("RegionalDamage", 4009348978, 1857516780),
    ("Character", 3039481810, 1975676705), ("NetTimestamp", 2428555334, 3459000585),
    ("RespawnNumber", 3039845814, 2991234449), ("LifeChangeEventIndex", 3084601965, 3814972267),
    ("VictimRespawnNumber", 3358662469, 564281702), ("bEquippableUsedZoomed", 1364725577, 105352998),
    ("bEquippableUsedInFocusMode", 2201769827, 4176443325),
)
_POINT = (
    ("DamagedComponent", 187630108), ("DamagedBone", 2979173670), ("bIsWallPenetration", 269137466),
    ("FalloffMultiplier", 4122399917), ("DamageDirection", 1928409662), ("DamageImpactLocation", 1759610743),
    ("DamageImpactNormal", 3521208826), ("DamageImpactBoneRelativeLocation", 602636452),
)
_TAIL = (
    ("KillsForKiller", 2119060437), ("KillsForVictim", 2146627669), ("DeathAnimMontage", 106995534),
    ("DeathMontageEffectOverride", 1712763745), ("DeathMontageEffectOverrideContext", 2397897524),
    ("DeathMontageEffectOverrideIsQueued", 2973509700),
)
_LIFE = {POINT: (314962236, 1435614478, 3234979, 3709621854, 3155865075),
         DIRECT: (771135212, 1477578271, 1537455328, 4098809706, 3883502598)}
NORMALS = {"DamageDirection", "DamageImpactNormal"}
VECTORS = {"DamageOrigin", "DamageImpactLocation", "DamageImpactBoneRelativeLocation"}
FLOATS = {"DamageTaken", "DamageDealt", "NetTimestamp", "FalloffMultiplier", "HealTaken", "DecayApplied"}
INTS = {"RespawnNumber", "VictimRespawnNumber", "LifeChangeEventIndex", "KillsForKiller", "KillsForVictim"}


def grouped(fields):
    return split_calls(fields, {name + ".DamageTaken" for name in CALLS})


def layout(fn, version):
    branch = version.removeprefix("china-")
    index = 1 if fn == POINT else 2
    initial = [(entry[0], entry[index]) for entry in _PRE
               if entry[0] != "DamageIconOverride" or branch >= "13.10"]
    extra = [(entry[0], entry[index]) for entry in _POST
             if entry[0] != "KillCreditPlayerState" or branch >= "13.01"]
    slots = dict(enumerate(initial))
    life = len(slots)
    slots[life] = arrays.LIFE, _LIFE[fn][0]
    slots.update(enumerate(extra, life + 6))
    if fn == POINT:
        slots.update(enumerate(_POINT, max(slots) + 1))
    assists = max(slots) + 1
    slots[assists] = arrays.ASSISTS, 785905880
    members = arrays.members(version)
    slots.update(enumerate(_TAIL, assists + len(members) + 2))
    nested = {life: tuple(zip(arrays.LIFE_KEYS, _LIFE[fn][1:], strict=True)), assists: members}
    return slots, nested


@lru_cache(maxsize=64)
def _signature(fn, version):
    # Only cache the built-in layout. The file's own declaration must still
    # match the parent and every nested member at the point of use.
    slots, nested = layout(fn, version)
    members = {name: (h, checksum) for h, (name, checksum) in slots.items()}
    required = frozenset(name for h, (name, _) in slots.items() if h not in nested)
    return members, nested, required


def read_value(row, key):
    if key == "DamagedBone":
        return fname(row, numbered=True)
    if key in NORMALS:
        bits = ExactBits(row["raw_bits"], row["bit_count"])
        if bits.end != 48:
            raise WireError("damage_normal_width")
        codes = struct.unpack("<3H", bits.raw)
        if key == "DamageImpactNormal" and not min(codes):
            raise WireError("damage_normal_range")
        return checked_vector(row, tuple((code - 32768) / 32767 for code in codes))
    if key in VECTORS:
        bits = ExactBits(row["raw_bits"], row["bit_count"])
        n = bits.read(6)
        if not 1 <= n <= 32 or not bits.read(1) or bits.remaining() != n * 3:
            raise WireError("damage_vector_width")
        bits.check_padding("damage_vector_width")
        sign = 1 << (n - 1)
        scale = 100 if key == "DamageOrigin" else 1
        return checked_vector(row, tuple(((bits.read(n) ^ sign) - sign) / scale for _ in range(3)))
    if key.startswith("b") or key == "DeathMontageEffectOverrideIsQueued":
        return small(row, 1, boolean=True)
    if key in FLOATS:
        return scalar(row, "f")
    if key in INTS:
        return scalar(row, "i")
    if key == "RegionalDamage":
        return small(row, 8)
    value = ref(row)
    if value and key == "DamageIconOverride":
        raise WireError("damage_icon")
    return value


def _saturation(version, path, values, registry):
    if (path != WORLD_SMOKE or values["Character"] or values["DamagedComponent"] or values["DamagedBone"] != "0"
            or values["RegionalDamage"] != 5 or values["bIsWallPenetration"]
            or any(any(values[k]) for k in ("DamageImpactNormal", "DamageImpactLocation", "DamageImpactBoneRelativeLocation"))):
        return False
    _, package = class_package(registry, values["DamageType"])
    routes = {"13.01": ("Cashew/S0/Ability_Q/DmgType_Cashew_Q_ShellShockGrenade",),
              "13.02": ("Grenadier/S0/Ability_Q/DmgType_Grenadier_StickyGrenade",)}
    origin = values["DamageOrigin"]
    return (version in routes and package.removeprefix("/Game/Characters/") in
            (*routes[version], "Cashew/S0/Ability_E/DmgType_Cashew_E_Missile")
            and all(abs(x) > 1 for x in origin)
            and values["DamageDirection"] == tuple(1 if x > 0 else -32768 / 32767 for x in origin))


@dataclass(frozen=True, slots=True)
class Decoder:
    build: str
    declared: dict
    registry: dict
    actors: object

    def decode(self, rows):
        if self.build not in SAMPLED_26 or not rows:
            raise WireError("damage_scope")
        index, first = rows[0]
        fn = (first["field_name"] or "").partition(".")[0]
        handle, crc = CALLS.get(fn, (-1, None))
        if (handle == -1 or first["group_path"] != CNC or first["handle"] != handle
                or self.declared.get(CNC, {}).get(handle) != (fn, crc)):
            raise WireError("damage_route")
        opened = self.actors.on_channel(first)
        obj, actor = first["object_net_guid"], first["actor_net_guid"]
        kind, outer = self.registry.get(obj, (None, None))
        if not opened or not obj or actor % 2 != obj % 2 or outer != actor or kind not in ("Damageable", "DamageHandlerComponent"):
            raise WireError("damage_source")
        version = self.build.removeprefix(RELEASE_PREFIX)
        members, nested, required = _signature(fn, version)
        declared = self.declared.get(BASE + ":" + fn, {})
        args, children, last = {}, [], -1
        for offset, (ordinal, r) in enumerate(rows):
            if index + offset != ordinal or not same_coordinates(r, first):
                raise WireError("damage_coordinates")
            name, _, key = (r["field_name"] or "").partition(".")
            if name != fn:
                raise WireError("damage_parameter")
            if key.startswith(arrays.LIFE + "["):
                children.append(r)
                continue
            slot, checksum = members.get(key, (-1, None))
            if (slot <= last or r["compatible_checksum"] != checksum or (children and key != arrays.LIFE)
                    or declared.get(slot) != (key, checksum)):
                raise WireError("damage_parameter")
            if fn == DIRECT and key == arrays.ASSISTS and r.get("value_str") is not None:
                check_assists(r, version, slot)
                r = dict(r, value_str=None)
            last = slot
            if slot in nested:
                if any(declared.get(slot + j) != member for j, member in enumerate(nested[slot], 1)):
                    raise WireError("damage_parameter")
                if key == arrays.LIFE:
                    check_array(r, "damage_typed_column", root=slot)
                else:
                    column = "value_str" if fn == POINT and key == arrays.ASSISTS else None
                    check_typed_column(r, column, "damage_typed_column")
            if key == arrays.LIFE:
                args[key] = arrays.life(r, fn, slot, arrays.LIFE_KEYS, children)
                children.clear()
            elif key == arrays.ASSISTS:
                args[key] = arrays.assists(r, fn, version, slot, self.declared, self.registry, self.actors)
            else:
                args[key] = read_value(r, key)
        if children or not required <= args.keys():
            raise WireError("damage_missing")
        path = opened["class_path"]
        if fn == POINT:
            minimum = min(args["DamageDirection"])
            if (minimum < -1 or minimum == 1) and not _saturation(version, path, args, self.registry):
                raise WireError("damage_normal_range")
        if arrays.LIFE not in args and (path != POST_DEATH or args["DamageTaken"] != 0 or args["Character"] != actor):
            raise WireError("damage_missing_life")
        return args
