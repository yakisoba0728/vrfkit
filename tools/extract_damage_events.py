#!/usr/bin/env python3
"""Derive damage_events.parquet from an export: one row per
`MulticastNotifyDamage_{Point,Base}` invocation (hit lines, the kill feed).

An invocation is a run of consecutive parameter rows sharing packet, channel,
actor, subobject and function; a parameter repeating inside the run starts the
next one, since the export carries no invocation id. The victim is the row's
actor -- the damaged component's owner -- never the `Character` parameter,
which is 0 on a killing blow against utility; `victim_subject` is set only for
a `SpawnedCharacter` pawn one player claims (player_identity.py). `NetTimestamp`
-3.4028e38 and `RespawnNumber` -1 are sentinels and become null (210 of 632
records on 13.01).

The weapon is `EquippableUsed`'s class (actors.parquet, then net_guids.parquet
for a GUID the actor table never opened). When the RPC names none, an
agent-ability object that `DamageCauser` names (a class path holding `/Ability_`:
Tejo's missile explosion) stands in for it -- never a pawn or a kill volume --
and `weapon_source` says which route resolved the row. `weapon_name` is the
equippable table's name, else `ABILITY_NAMES`' (the equippable table prices
weapons by name, so its entries are not extended here). `damage_type` is the
DamageType class's NetGUID and `damage_type_name` its net_guids.parquet path.

A SpawnedCharacter write proves a player body even when the manifest omits
the player's subject. Killing blows and characterDeath events (victim = word1)
on these bodies must pair one to one in time order. Non-body victims are
counted separately. Missing event keys still fail the pairing check.
"""

from __future__ import annotations

import math
from collections import Counter, defaultdict
from contextlib import closing
from pathlib import Path

import pyarrow as pa

from damage_calls import CNC, read_value
from equippable_table import EQUIPPABLE_BY_PATH
from atomic_io import load_manifest, parquet_cli
from export_scan import is_u32
from player_identity import COUNT_KEYS as IDENTITY_KEYS, load_player_bodies, manifest_subjects
from wire_bits import (VALUE_COLUMNS, InputError, character_deaths, check_typed_column,
                       column_values, finite_vector_text, iter_selected, load_net_guids, read_parquet,
                       require_field_keys, require_u32_keys, string_flags, uint32_column, unique_names)

FUNCTIONS = ("MulticastNotifyDamage_Point", "MulticastNotifyDamage_Base")
#: Parameter -> (column, value column); vectors are "(x,y,z)" strings.
SCALARS = {
    "DamagerPlayerState": ("damager_player_state", "value_i64"),
    "EquippableUsed": ("weapon_net_guid", "value_i64"),
    "DamageDealt": ("damage_dealt", "value_f64"), "DamageTaken": ("damage_taken", "value_f64"),
    "FalloffMultiplier": ("falloff", "value_f64"), "DamagedBone": ("bone", "value_str"),
    "RegionalDamage": ("regional_damage", "value_i64"), "bDamageKilledTarget": ("killed", "value_bool"),
    "bIsWallPenetration": ("wallbang", "value_bool"), "NetTimestamp": ("net_timestamp", "value_f64"),
    "RespawnNumber": ("respawn_number", "value_i64"),
}
_TYPES = {"value_i64": pa.int64(), "value_f64": pa.float64(), "value_str": pa.string(),
          "value_bool": pa.bool_()}
VECTORS = {"DamageOrigin": "origin", "DamageImpactLocation": "impact", "DamageDirection": "direction"}
#: Columns appended after the vectors: already typed by the overlay, on _Point
#: and (but the normal) _Base alike.
EXTRA_SCALARS = {
    "KillCreditPlayerState": ("kill_credit_player_state", "value_i64"),
    "DamageType": ("damage_type", "value_i64"),
    "bEquippableUsedZoomed": ("is_zoomed", "value_bool"),
    "bEquippableUsedInFocusMode": ("is_focus_mode", "value_bool"),
}
NORMAL = ("DamageImpactNormal", "impact_normal")
_VECTOR_PREFIXES = {**VECTORS, NORMAL[0]: NORMAL[1]}
_SCALAR_COLUMNS = SCALARS | EXTRA_SCALARS
_PARAMETER_COLUMNS = {
    **{name: source for name, (_, source) in _SCALAR_COLUMNS.items()},
    **dict.fromkeys(_VECTOR_PREFIXES, "value_str"),
    "DamageCauser": "value_i64",
}
#: A GUID of 0 is the null reference in these columns.
GUID_COLUMNS = ("weapon_net_guid", "damager_player_state", "kill_credit_player_state", "damage_type")
#: Agent ability class -> display name, for the weapons equippable_table.py does
#: not list. Chosen from the class names, not the wire: every class here was
#: seen as `EquippableUsed` or `DamageCauser` in a 13.01-13.11 export.
ABILITY_NAMES = {
    "/Game/Characters/Cashew/S0/Ability_E/Ability_Cashew_E_Airstrike.Ability_Cashew_E_Airstrike_C":
        "Guided Salvo",
    "/Game/Characters/Cashew/S0/Ability_E/GameObject_Cashew_E_Explosion.GameObject_Cashew_E_Explosion_C":
        "Guided Salvo",
    "/Game/Characters/Cashew/S0/Ability_Q/GameObject_Cashew_Q_ShellShockGrenade."
    "GameObject_Cashew_Q_ShellShockGrenade_C": "Special Delivery",
    "/Game/Characters/Cashew/S0/Ability_X/Ability_Cashew_X_Airstrike.Ability_Cashew_X_Airstrike_C":
        "Armageddon",
    "/Game/Characters/Sprinter/S0/Ability_X/Gun_Sprinter_X_HeavyLightningGun_Production."
    "Gun_Sprinter_X_HeavyLightningGun_Production_C": "Overdrive",
    "/Game/Characters/Grenadier/S0/Ability_Q/Ability_Grenadier_Q_BasicSemtex."
    "Ability_Grenadier_Q_BasicSemtex_C": "FRAG/ment",
    "/Game/Characters/Wushu/S0/Ability_X/Ability_Wushu_X_Dagger_Production."
    "Ability_Wushu_X_Dagger_Production_C": "Blade Storm",
    "/Game/Characters/Clay/S0/Ability_4/Ability_Clay_4_ClusterGrenade.Ability_Clay_4_ClusterGrenade_C":
        "Paint Shells",
    "/Game/Characters/Clay/S0/Ability_4/Projectile_Clay_4_Projectile_Secondary."
    "Projectile_Clay_4_Projectile_Secondary_C": "Paint Shells",
    "/Game/Characters/Clay/S0/Ability_X/Ability_Clay_X_RocketLauncher.Ability_Clay_X_RocketLauncher_C":
        "Showstopper",
    "/Game/Characters/Hunter/S0/Ability_X/Ability_Hunter_X_LaserMulti.Ability_Hunter_X_LaserMulti_C":
        "Hunter's Fury",
    "/Game/Characters/Hunter/S0/Ability_4/GameObject_Hunter_4_ExplosiveBolt_Explosion."
    "GameObject_Hunter_4_ExplosiveBolt_Explosion_C": "Shock Bolt",
    "/Game/Characters/Phoenix/S0/Ability_4/Production/Ability_Phoenix_4_Molotov_Production."
    "Ability_Phoenix_4_Molotov_Production_C": "Hot Hands",
    "/Game/Characters/AggroBot/S0/Ability_4/Ability_Aggrobot_C_ExplodeyPatch."
    "Ability_Aggrobot_C_ExplodeyPatch_C": "Mosh Pit",
}
#: A `DamageCauser` class standing in for a missing `EquippableUsed` is an
#: agent ability object; a pawn, controller or kill volume is not a weapon.
ABILITY_CAUSER_MARK = "/Ability_"
WEAPON_SOURCES = ("equippable", "net_guid", "damage_causer")
SENTINELS = {"net_timestamp": -3.4028234663852886e38, "respawn_number": -1}
#: A killing blow lands 8-31 ms after its characterDeath (3,148 pairs, 22 exports).
KILL_FEED_SLACK_MS = 100

SCHEMA = pa.schema([
    ("time_ms", pa.int64()), ("packet_id", pa.int64()), ("function", pa.string()),
    ("victim_actor_net_guid", pa.int64()),
    *((name, pa.string()) for name in ("victim_class_path", "victim_subject", "damager_subject",
                                        "weapon_class_path", "weapon_name")),
    *((column, _TYPES[value]) for column, value in SCALARS.values()),
    *((f"{v}_{axis}", pa.float64()) for v in VECTORS.values() for axis in "xyz"),
    *((column, _TYPES[value]) for column, value in EXTRA_SCALARS.values()),
    *((f"{NORMAL[1]}_{axis}", pa.float64()) for axis in "xyz"),
    ("damage_type_name", pa.string()), ("weapon_source", pa.string()),
])
COUNT_KEYS = (*FUNCTIONS, "repeated-parameter splits", "sentinels nulled",
              "unrecognised damage function rows", "damage calls without a damager subject",
              "killing blows on a body without a subject", "killing blows without a player body",
              "characterDeath events without a player body",
              "untyped parameter rows", "non-finite scalar values", "unparsed vectors",
              "actor GUIDs with two classes",
              "weapon GUIDs without a class", "weapon classes from net_guids",
              "weapon classes from DamageCauser", "weapon classes without a display name",
              "damage types without a name", "killing blows on a player body",
              "characterDeath events", "kill feed pairs", "killing blows without a death",
              "deaths without a killing blow", *(f"player_identity {k}" for k in IDENTITY_KEYS))


def actor_classes(export: Path, counts: Counter) -> dict:
    """actor GUID -> class path from actors.parquet; a GUID opened as two classes maps to None."""
    table = read_parquet(export / "actors.parquet", columns=["actor_net_guid", "class_path"])
    guids = uint32_column(table["actor_net_guid"], "actor_net_guid", "actors")
    if guids.null_count:
        raise InputError("actors.parquet has a null actor_net_guid")
    classes, conflicts = unique_names(zip(column_values(guids), column_values(table["class_path"]), strict=True))
    counts["actor GUIDs with two classes"] += len(conflicts)
    return classes


def net_guid_paths(export: Path) -> dict:
    """NetGUID -> path from net_guids.parquet, or {} when the export has none."""
    try:
        return load_net_guids(export, "path")
    except FileNotFoundError:
        return {}


def resolve_weapon(guid, causer, classes: dict, net_paths: dict, counts: Counter):
    """`(class path, source)` of a weapon: the equippable's class, else its
    net_guids path, else the ability object `DamageCauser` names."""
    if guid:
        if classes.get(guid):
            return classes[guid], "equippable"
        if net_paths.get(guid):
            counts["weapon classes from net_guids"] += 1
            return net_paths[guid], "net_guid"
        counts["weapon GUIDs without a class"] += 1
        return None, None
    path = classes.get(causer) if causer else None
    if not path:
        path = net_paths.get(causer) if causer else None
    if path and ABILITY_CAUSER_MARK in path:
        counts["weapon classes from DamageCauser"] += 1
        return path, "damage_causer"
    return None, None


_DAMAGE_COLUMNS = ["time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
                   "field_name", "group_path", "raw_bits", "bit_count", *VALUE_COLUMNS]


def _damage_field(name):
    if name is None:
        return False
    if not isinstance(name, str):
        raise InputError("fields.parquet has a non-string field_name")
    return name.startswith("MulticastNotifyDamage_")


def invocations(export: Path, counts: Counter):
    """Yield (first row, {parameter: row}) per invocation, in wire order."""
    def mask(batch):
        return string_flags(batch.column("field_name"), _damage_field)

    with closing(iter_selected(export / "fields.parquet", _DAMAGE_COLUMNS, mask)) as rows:
        yield from _group_damage(rows, counts)


def _check_parameter(ordinal, row, parameter, source):
    # A legacy export can omit raw bits and unused projections. The selected
    # parameter must still have its own typed column, even if its value is null.
    typed = row if len(row) == len(_DAMAGE_COLUMNS) else dict.fromkeys(VALUE_COLUMNS) | row
    reason = f"fields row {ordinal} has invalid {parameter}"
    check_typed_column(typed, source, reason)
    value = row[source]
    if value is None:
        return
    if row.get("raw_bits") is not None:
        read_value(typed, parameter)
    elif source == "value_i64":
        if parameter == "RespawnNumber":
            valid = -(1 << 31) <= value < (1 << 31)
        elif parameter == "RegionalDamage":
            valid = 0 <= value < 256
        else:
            valid = is_u32(value)
        if not valid:
            raise InputError(reason)


def _group_damage(rows, counts):
    key, current, first, previous = None, None, None, None
    for ordinal, row in rows:
        function, _, parameter = row["field_name"].partition(".")
        if function not in FUNCTIONS or not parameter or row["group_path"] != CNC:
            counts["unrecognised damage function rows"] += 1
            continue
        require_field_keys(ordinal, row)
        require_u32_keys(ordinal, row, "fields", "channel_index")
        row_key = (row["time_ms"], row["packet_id"], row["channel_index"], row["actor_net_guid"],
                   row["object_net_guid"], function)
        if row_key != key or ordinal != previous + 1 or parameter in current:
            if row_key == key and ordinal == previous + 1:
                counts["repeated-parameter splits"] += 1
            if current is not None:
                yield first, current
            key, current, first = row_key, {}, row
        previous = ordinal
        if source := _PARAMETER_COLUMNS.get(parameter):
            _check_parameter(ordinal, row, parameter, source)
        current[parameter] = row
    if current is not None:
        yield first, current


def build(export: Path) -> tuple[list[dict], Counter, list[str]]:
    counts, problems = Counter(dict.fromkeys(COUNT_KEYS, 0)), []
    manifest = load_manifest(export)
    identity = load_player_bodies(export, manifest)
    counts.update({f"player_identity {k}": v for k, v in identity.counts.items()})
    bodies = identity.subjects
    body_guids = set(bodies) | identity.conflicts
    body_guids.update(pawn for writes in identity.history.values() for _, _, pawn in writes if pawn)
    subject_of_state = manifest_subjects(manifest)
    classes = actor_classes(export, counts)
    net_paths = net_guid_paths(export)
    rows, blows, deaths = [], defaultdict(list), defaultdict(list)
    empty_event = dict.fromkeys(SCHEMA.names)
    for first, parameters in invocations(export, counts):
        function = first["field_name"].split(".", 1)[0]
        counts[function] += 1
        victim = first["actor_net_guid"]
        out = empty_event.copy()
        out.update(time_ms=first["time_ms"], packet_id=first["packet_id"],
                   function=function.rsplit("_", 1)[1], victim_actor_net_guid=victim,
                   victim_class_path=classes.get(victim), victim_subject=bodies.get(victim))
        for parameter, (column, value_column) in _SCALAR_COLUMNS.items():
            row = parameters.get(parameter)
            if row is None:
                continue
            value = row[value_column]
            if value is None:
                counts["untyped parameter rows"] += 1
            elif SENTINELS.get(column) == value:
                counts["sentinels nulled"] += 1
                value = None
            elif value_column == "value_f64" and not math.isfinite(value):
                counts["non-finite scalar values"] += 1
                value = None
            out[column] = value
        for parameter, prefix in _VECTOR_PREFIXES.items():
            if parameter not in parameters:
                continue
            vector = finite_vector_text(parameters[parameter]["value_str"])
            if vector is None:
                counts["unparsed vectors"] += 1
                continue
            out[f"{prefix}_x"], out[f"{prefix}_y"], out[f"{prefix}_z"] = vector
        for column in GUID_COLUMNS:
            out[column] = out[column] or None  # GUID 0 is the null reference
        out["damager_subject"] = subject_of_state.get(out["damager_player_state"])
        counts["damage calls without a damager subject"] += out["damager_subject"] is None
        causer = parameters.get("DamageCauser")
        causer_guid = causer["value_i64"] if causer else None
        if causer is not None and causer_guid is None:
            counts["untyped parameter rows"] += 1
        out["weapon_class_path"], out["weapon_source"] = resolve_weapon(
            out["weapon_net_guid"], causer_guid, classes, net_paths, counts)
        if out["weapon_class_path"]:
            hit = EQUIPPABLE_BY_PATH.get(out["weapon_class_path"])
            out["weapon_name"] = ABILITY_NAMES.get(out["weapon_class_path"]) or (hit[0] if hit else None)
            counts["weapon classes without a display name"] += out["weapon_name"] is None
        if out["damage_type"]:
            out["damage_type_name"] = net_paths.get(out["damage_type"])
            counts["damage types without a name"] += out["damage_type_name"] is None
        rows.append(out)
        if out["killed"]:
            if victim in body_guids:
                blows[victim].append(out["time_ms"])
                counts["killing blows on a body without a subject"] += out["victim_subject"] is None
            else:
                counts["killing blows without a player body"] += 1

    for _, time_ms, victim in character_deaths(export):
        counts["characterDeath events"] += 1
        if victim and victim not in body_guids:
            counts["characterDeath events without a player body"] += 1
            continue
        deaths[victim].append(time_ms)
    for victim in blows.keys() | deaths.keys():
        blow_all, death_all = blows[victim], deaths[victim]
        blow_times = sorted(t for t in blow_all if type(t) is int)
        death_times = sorted(t for t in death_all if type(t) is int)
        # Skip expired deaths without shifting every later match by one.
        paired = cursor = 0
        for blow in blow_times:
            while cursor < len(death_times) and death_times[cursor] < blow - KILL_FEED_SLACK_MS:
                cursor += 1
            if cursor < len(death_times) and death_times[cursor] <= blow:
                paired += 1
                cursor += 1
        counts["killing blows on a player body"] += len(blow_all)
        counts["kill feed pairs"] += paired
        counts["killing blows without a death"] += len(blow_all) - paired
        counts["deaths without a killing blow"] += len(death_all) - paired
    if counts["killing blows without a death"] or counts["deaths without a killing blow"]:
        problems.append("the kill feed does not pair one to one with characterDeath")
    return rows, counts, problems


def main(argv=None) -> int:
    return parquet_cli(__doc__, build, SCHEMA, "damage invocation(s)", argv, source=Path(__file__))


if __name__ == "__main__":
    raise SystemExit(main())
