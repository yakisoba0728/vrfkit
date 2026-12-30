"""Damage notifications with typed scalar, vector and independent death evidence."""
from __future__ import annotations

import math
from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from ..core.columnar import column_values
from ..parquet import Export, projected_file
from ..parquet._io import check_cancel
from ..parquet.ability_classes import ABILITY_CLASSES, ability_segment
from ..parquet.damage_calls import CALLS, CNC, read_value
from ..parquet.equippable_table import EQUIPPABLE_BY_PATH
from ..parquet.player_identity import PendingBodies, manifest_subjects
from ..parquet.reader import require_projection, require_text_columns
from ..wire import (OBJECT_COORDINATES, VALUE_COLUMNS, InputError, check_typed_column, finite_vector_text,
                    is_u32, require_field_keys, require_u32_keys)
from ._model import Table

LAYOUT = (
    "time_ms:l packet_id:l function:s victim_actor_net_guid:l victim_class_path:s victim_subject:s "
    "damager_subject:s weapon_class_path:s weapon_name:s damager_player_state:l weapon_net_guid:l "
    "damage_dealt:d damage_taken:d falloff:d bone:s regional_damage:l killed:b wallbang:b net_timestamp:d "
    "respawn_number:l origin_x:d origin_y:d origin_z:d impact_x:d impact_y:d impact_z:d direction_x:d "
    "direction_y:d direction_z:d kill_credit_player_state:l damage_type:l is_zoomed:b is_focus_mode:b "
    "impact_normal_x:d impact_normal_y:d impact_normal_z:d damage_type_name:s weapon_source:s"
)
COLUMNS = tuple(item.partition(":")[0] for item in LAYOUT.split())
SCALARS = {
    "value_i64": {"DamagerPlayerState": "damager_player_state", "EquippableUsed": "weapon_net_guid",
                  "RegionalDamage": "regional_damage", "RespawnNumber": "respawn_number",
                  "KillCreditPlayerState": "kill_credit_player_state", "DamageType": "damage_type",
                  "DamageCauser": "causer"},
    "value_bool": {"bDamageKilledTarget": "killed", "bIsWallPenetration": "wallbang",
                   "bEquippableUsedZoomed": "is_zoomed", "bEquippableUsedInFocusMode": "is_focus_mode"},
    "value_str": {"DamagedBone": "bone"},
    "value_f64": {"DamageDealt": "damage_dealt", "DamageTaken": "damage_taken",
                  "FalloffMultiplier": "falloff", "NetTimestamp": "net_timestamp"},
}
VECTORS = {"DamageOrigin": "origin", "DamageDirection": "direction",
           "DamageImpactLocation": "impact", "DamageImpactNormal": "impact_normal"}
PARAMS = {name: (key, label) for key, fields in SCALARS.items() for name, label in fields.items()}
PARAMS.update({name: ("value_str", label) for name, label in VECTORS.items()})
MEMBERS = {fn + "." + key: (key, *spec) for fn in CALLS for key, spec in PARAMS.items()}
COORDINATES = itemgetter(*OBJECT_COORDINATES)
SENTINEL = {"net_timestamp": -3.4028234663852886e38, "respawn_number": -1}
LAG_MS = 50
COUNT_KEYS = (
    *CALLS, "repeated-parameter splits", "sentinels nulled", "unrecognised damage function rows",
    "damage calls without a damager subject", "killing blows on a body without a subject",
    "killing blows without a player body", "characterDeath events without a player body",
    "untyped parameter rows", "non-finite scalar values", "unparsed vectors", "actor GUIDs with two classes",
    "weapon GUIDs without a class", "weapon classes from net_guids", "weapon classes from DamageCauser",
    "weapon classes without a display name", "damage types without a name", "killing blows on a player body",
    "characterDeath events", "kill feed pairs", "killing blows without a death", "deaths without a killing blow",
    "ambiguous killing blows", "multiply claimed deaths",
)


def invocations(source: Export, counts, *, spawns: PendingBodies | None = None):
    last, key, group = -2, None, []
    members = set()
    keys = (*OBJECT_COORDINATES, "group_path", "field_name")
    projection = (*keys, "raw_bits", "bit_count", *VALUE_COLUMNS)
    labels = ("SpawnedCharacter",) if spawns is not None else ()
    for i, row in source.fields(labels, prefixes=["MulticastNotifyDamage_"], columns=projection,
                                required=(*keys, "value_i64") if labels else keys):
        if spawns is not None and row["field_name"] == "SpawnedCharacter":
            spawns.append(row)
            continue
        function, _, parameter = row["field_name"].partition(".")
        if row["group_path"] != CNC or function not in CALLS or not parameter:
            counts["unrecognised damage function rows"] += 1
            continue
        require_field_keys(i, row)
        require_u32_keys(i, row, "fields", "channel_index")
        origin = function, COORDINATES(row)
        if group and (last + 1 != i or key != origin or parameter in members):
            counts["repeated-parameter splits"] += int(key == origin and last + 1 == i)
            yield group
            group = []
            members.clear()
        members.add(parameter)
        group.append((i, row))
        last, key = i, origin
    if group:
        yield group


def _parameter(row, key, column):
    if column not in row:
        raise InputError("missing damage projection")
    check_typed_column(row, column, "invalid damage projection")
    value = row[column]
    if value is None:
        return None
    if row.get("raw_bits") is not None:
        read_value(row, key)
    elif column == "value_i64":
        bounds = {"RespawnNumber": (-(2**31), 2**31), "RegionalDamage": (0, 256)}
        lo, hi = bounds.get(key, (0, 2**32))
        if not lo <= value < hi:
            raise InputError("invalid damage parameter")
    return value


def resolve_weapon(guid, causer, classes, net_paths, counts):
    if guid:
        if classes.get(guid):
            return classes[guid], "equippable"
        if net_paths.get(guid):
            counts["weapon classes from net_guids"] += 1
            return net_paths[guid], "net_guid"
        counts["weapon GUIDs without a class"] += 1
    elif causer:
        candidate = classes.get(causer) or net_paths.get(causer)
        if candidate and ability_segment(candidate) and not candidate.endswith(("_PC_C", "_ClassNetCache")):
            counts["weapon classes from DamageCauser"] += 1
            return candidate, "damage_causer"
    return None, None


def _deaths(source, records, identity, counts):
    known = identity.subjects.keys() | identity.conflicts
    known.update(pawn for log in identity.history.values() for _, _, pawn in log if pawn)
    fatal, feed = defaultdict(list), defaultdict(list)
    for record in records:
        pawn = record["victim_actor_net_guid"]
        record["victim_subject"] = identity.subjects.get(pawn)
        if record["killed"]:
            if pawn in known:
                fatal[pawn].append(record["time_ms"])
                counts["killing blows on a body without a subject"] += record["victim_subject"] is None
            else:
                counts["killing blows without a player body"] += 1
    for index, row in source.events(["characterDeath"], ["group", "time1", "word1"]):
        pawn, t = row["word1"], row["time1"]
        if any(k is not None and not is_u32(k) for k in (pawn, t)):
            raise InputError(f"invalid death event at row {index}")
        counts["characterDeath events"] += 1
        if pawn and pawn not in known:
            counts["characterDeath events without a player body"] += 1
        else:
            feed[pawn].append(t)
    for pawn in feed.keys() | fatal.keys():
        hits = sorted(fatal[pawn])
        times = sorted(t for t in feed[pawn] if t is not None)
        multiplicity = [bisect_right(hits, t + LAG_MS) - bisect_left(hits, t) for t in times]
        unique = 0
        counts["multiply claimed deaths"] += sum(v > 1 for v in multiplicity)
        for at in hits:
            left, right = bisect_left(times, at - LAG_MS), bisect_right(times, at)
            unique += right == left + 1 and multiplicity[left] == 1
            counts["ambiguous killing blows"] += right > left + 1
        counts["kill feed pairs"] += unique
        counts["killing blows without a death"] += len(hits) - unique
        counts["deaths without a killing blow"] += len(feed[pawn]) - unique
        counts["killing blows on a player body"] += len(hits)


def _net_paths(source):
    names = {}
    if not source.has("net_guids"):
        return names
    columns = ["net_guid", "path"]
    with projected_file(source.table("net_guids")) as table:
        require_projection(table, columns)
        require_text_columns(table.schema_arrow, "path")
        base = 0
        for batch in table.iter_batches(columns=columns, use_threads=False):
            check_cancel()
            pairs = zip(column_values(batch["net_guid"]), column_values(batch["path"]), strict=True)
            for i, (guid, path) in enumerate(pairs, base):
                if not is_u32(guid):
                    raise InputError(f"net_guids row {i} has invalid net_guid")
                if guid in names:
                    raise InputError("duplicate NetGUID")
                names[guid] = path
            base += len(batch)
    return names


def build(source: Export) -> Table:
    subjects = manifest_subjects(source.info)
    classes, conflicts = source.names(actors=True)
    names = _net_paths(source)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    counts["actor GUIDs with two classes"] = len(conflicts)
    records, spawns = [], PendingBodies()
    for run in invocations(source, counts, spawns=spawns):
        first = run[0][1]
        fn = first["field_name"].split(".")[0]
        counts[fn] += 1
        victim = first["actor_net_guid"]
        record = dict.fromkeys(COLUMNS)
        record.update(function=fn.rsplit("_", 1)[1], time_ms=first["time_ms"], packet_id=first["packet_id"],
                      victim_actor_net_guid=victim, victim_class_path=classes.get(victim))
        for _, row in run:
            member = MEMBERS.get(row["field_name"])
            if member is None:
                continue
            name, column, label = member
            value = _parameter(row, name, column)
            if name in VECTORS:
                point = finite_vector_text(value)
                if point:
                    record.update({f"{label}_{k}": v for k, v in zip("xyz", point, strict=True)})
                else:
                    counts["unparsed vectors"] += 1
            elif value is None:
                counts["untyped parameter rows"] += 1
            elif SENTINEL.get(label) == value:
                counts["sentinels nulled"] += 1
            elif column == "value_f64" and not math.isfinite(value):
                counts["non-finite scalar values"] += 1
            else:
                record[label] = value
        for key in ("weapon_net_guid", "damager_player_state", "kill_credit_player_state", "damage_type"):
            record[key] = record[key] or None
        record["damager_subject"] = subjects.get(record["damager_player_state"])
        counts["damage calls without a damager subject"] += record["damager_subject"] is None
        path, kind = resolve_weapon(record["weapon_net_guid"], record.pop("causer", None), classes, names, counts)
        record.update(weapon_class_path=path, weapon_source=kind)
        if path:
            ability = ABILITY_CLASSES.get(path)
            weapon = EQUIPPABLE_BY_PATH.get(path)
            record["weapon_name"] = weapon[0] if weapon else ability and ability.ability_name
            counts["weapon classes without a display name"] += record["weapon_name"] is None
        if record["damage_type"]:
            record["damage_type_name"] = names.get(record["damage_type"])
            counts["damage types without a name"] += record["damage_type_name"] is None
        records.append(record)
    identities = spawns.resolve(source)
    counts.update({f"player_identity {k}": v for k, v in identities.counts.items()})
    _deaths(source, records, identities, counts)
    issues = ("kill feed is not one-to-one",) if counts["killing blows without a death"] or counts["deaths without a killing blow"] else ()
    return Table(LAYOUT, records, counts, issues)
