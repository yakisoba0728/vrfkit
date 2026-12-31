"""Valplay nesting, wire-preferred fields and per-invocation damage and shot data."""
from __future__ import annotations

import base64
import re
from functools import lru_cache

from ..wire import MAX_ELEMENTS, InputError, is_u32
from ._io import loads
from .bundle_shots import EffectBlob, EffectBlobs, ShotContext, build_shot_event, bump, parse_vector_or_none
from .replication_schema import declaration_groups

RAW_BLOB_PREFERRED = {"RoundInfos": "TArray<FAresPlayerRoundInfo>"}
SHOT = "ReplayPlayContinuousEffectAtLocation"
BLOBS = ("FloatValues", "ObjectValues", "VectorValues")
DAMAGE_RPC_NAMES = frozenset(("MulticastNotifyDamage_Base", "MulticastNotifyDamage_Point"))
DAMAGE_BLOBS = frozenset(("LifeChangeEvents", "DeathMontageEffectOverride", "DeathMontageEffectOverrideContext"))
RAW_SOURCED_RPC_PARAMS = {SHOT: frozenset(BLOBS), **dict.fromkeys(DAMAGE_RPC_NAMES, DAMAGE_BLOBS)}
DAMAGE_VECTORS = {"DamageOrigin", "DamageImpactLocation", "DamageImpactBoneRelativeLocation",
                  "DamageDirection", "DamageImpactNormal"}
DAMAGE_FLAGS = {"bDamageKilledTarget", "bAliveAfterDamage", "bIsWallPenetration",
                "bEquippableUsedZoomed", "bEquippableUsedInFocusMode"}
REGIONAL_DAMAGE_MAP = {i: "regional_damage__" + label for i, label in enumerate(
    ("normal", "headshot", "legshot", "region_count", "invalid__radial", "invalid", "count_plus_one"))}
COMBAT_REPORT_GROUP = "CombatReportComponent"
TAG_GROUP = "NetworkGameplayTagNodeIndex"
REGION = ("Region", "Hits", "Damage", "IsWallPen", "IsKill", "DestroyedArmor")
LEGACY = {3: "RoundNumber", 5: "RoundNumber", 11: "Subject", 12: "Team", 13: "CharacterIcon",
          **dict(enumerate(("DamageDealt", "HitsDealt", "DamageReceived", "HitsReceived", "DidKill",
                            "AssistType", "KillerPlayerState", "WasKiller"), 18)),
          **dict(enumerate(REGION, 45)), **dict(enumerate(REGION, 80)),
          96: "CombatReportIndex", 98: "ResurrectorPlayerState", 103: "Died"}
SPELLINGS = {key: key for key in (*LEGACY.values(), "DamageIcon")}
SPELLINGS.update(RoundNum="RoundNumber", ParticipantSubject="Subject", ParticipantTeamName="Team",
                 ParticipantCharacterIcon="CharacterIcon", DamageRecieved="DamageReceived",
                 HitsRecieved="HitsReceived", ParticipantsKillerState="KillerPlayerState")
SPELLINGS.update({"b" + name: name for name in ("WasKiller", "DidKill", "IsWallPen", "IsKill", "Died")})
CONTAINERS = {"Reports", "Interactions", "DealtInteractions", "ReceivedInteractions", "Regions", "_raw"}
PART = re.compile(r"([a-zA-Z_][A-Za-z_0-9]*)(?:\[(\d+)\])?")


def declared_names(manifest, *, include_tags=False):
    groups = {}
    if manifest.get("net_field_export_groups") is None:
        return groups
    for path, fields in declaration_groups(manifest, allow_missing_fields=True):
        if COMBAT_REPORT_GROUP not in path and not (include_tags and path == TAG_GROUP):
            continue
        if path in groups:
            raise InputError("repeated bundle group declaration")
        mapping = groups[path] = {}
        for record in fields:
            slot, label = record.get("handle"), record.get("name")
            if (not is_u32(slot) or slot in mapping or
                    (not isinstance(label, str) and (path == TAG_GROUP or label is not None))):
                raise InputError("ambiguous bundle field declaration")
            mapping[slot] = label if path == TAG_GROUP else SPELLINGS.get(label, f"_h{slot}")
    return groups


def combat_report_leaf_name(group_path, field_name, handle, declared_names=None):
    if not group_path or COMBAT_REPORT_GROUP not in group_path or not field_name.startswith("Rounds["):
        return field_name
    normalized = field_name.replace(".RegionalDamageInteractions[", ".Regions[")
    prefix, _, name = normalized.rpartition(".")
    if not prefix or name in CONTAINERS:
        return normalized
    if name == "RegionalDamageInteractions":
        return prefix + ".Regions"
    fallback = f"_h{handle}"
    if declared_names is not None and group_path in declared_names:
        label = declared_names[group_path].get(handle, fallback)
    elif field_name != normalized:
        label = SPELLINGS.get(name, fallback)
    elif handle in (4, 10, 26, 44, 61, 79):
        return normalized
    else:
        label = LEGACY.get(handle, fallback)
    return prefix + "." + label


def to_package_path(class_path):
    folder, sep, name = class_path.rpartition("/")
    return folder + sep + name.partition(".")[0]


def raw_blob(data, bits):
    if not isinstance(data, (bytes, bytearray, memoryview)) or not is_u32(bits):
        raise InputError("invalid raw blob bytes or bit count")
    return dict(BitCount=bits, Data=base64.b64encode(data).decode("ascii"))


def _value(cols, i, tally):
    if cols.multiple[i]:
        bump(tally, "multi_typed_rows")
    if cols.typed[i] is not None or cols.raw_bits[i] is None:
        return cols.typed[i], False
    return raw_blob(cols.raw_bits[i], cols.bit_count[i]), True


@lru_cache(maxsize=4096)
def _path(key):
    result, invalid = [], 0
    for part in key.split("."):
        match = PART.fullmatch(part)
        if match:
            index = int(match[2]) if match[2] is not None else None
            if index is not None and index >= MAX_ELEMENTS:
                raise InputError("array index exceeds the wire limit")
            result.append((match[1], index))
        else:
            invalid += "[" in part or "]" in part
            result.append((part, None))
    return tuple(result), invalid


class _Branch(dict):
    """Distinguish implicit containers from a dictionary supplied by an actual row."""


class _Index(int):
    """An explicit Index property may replace an inferred subscript without loss."""


def _replaced(prior, tally):
    if isinstance(prior, (_Branch, list)):
        if prior:
            bump(tally, "payload_shape_conflicts")
    elif not isinstance(prior, _Index):
        bump(tally, "property_key_collisions")


def _assign(node, parts, item, tally):
    for step, (key, index) in enumerate(parts):
        end = step + 1 == len(parts)
        if index is None:
            if end:
                if key in node:
                    _replaced(node[key], tally)
                node[key] = item
            else:
                if key in node and not isinstance(node[key], dict):
                    bump(tally, "payload_shape_conflicts")
                    node[key] = _Branch()
                node = node.setdefault(key, _Branch())
            continue
        if key in node and not isinstance(node[key], list):
            bump(tally, "payload_shape_conflicts")
            node[key] = []
        array = node.setdefault(key, [])
        array.extend(None if end else _Branch() for _ in range(index + 1 - len(array)))
        if end:
            if array[index] is not None:
                _replaced(array[index], tally)
            array[index] = item
        else:
            if not isinstance(array[index], dict):
                if array[index] is not None:
                    bump(tally, "payload_shape_conflicts")
                array[index] = _Branch()
            node = array[index]
            node.setdefault("Index", _Index(index))


def _compact(node):
    # Remove synthetic empty object slots only. Holes in scalar arrays are positional.
    if isinstance(node, dict):
        for child in node.values():
            _compact(child)
    elif isinstance(node, list):
        node[:] = [value for value in node if not isinstance(value, _Branch) or value]
        for value in node:
            _compact(value)


@lru_cache(maxsize=4096)
def _prefixes(path):
    return tuple(path[:n] for n, char in enumerate(path) if char == "[")


def property_payload(cols, row_indices, tally, gp, combat_report_names=None):
    names = cols.field_name
    parents = {prefix for i in row_indices if names[i] and "[" in names[i] for prefix in _prefixes(names[i])}
    values, required, written = {}, set(), set()
    nested = False
    for i in row_indices:
        name = names[i]
        if not name:
            bump(tally, "unnamed_property_rows")
            continue
        item, raw = _value(cols, i, tally)
        if name in RAW_BLOB_PREFERRED:
            required.add(name)
            if name in values:
                bump(tally, "property_key_collisions")
            if cols.raw_bits[i] is not None:
                blob = item if raw else raw_blob(cols.raw_bits[i], cols.bit_count[i])
                values[name] = dict(blob, TypeName=RAW_BLOB_PREFERRED[name])
                written.add(name)
            elif item is not None and name not in written:
                values[name] = item
            continue
        if name in parents:
            continue
        if item is None:
            bump(tally, "empty_property_rows")
            continue
        if COMBAT_REPORT_GROUP in gp:
            name = combat_report_leaf_name(gp, name, cols.handle[i], combat_report_names)
        if cols.has_bool[i] and name.startswith("b") and name[1:2].isupper():
            name = name[1:]
        if isinstance(item, str):
            if name == "ReplicatedGravityDirection":
                item = parse_vector_or_none(item) or item
            elif name == "ReplicatedMovement":
                item = loads(item)
                if not isinstance(item, dict):
                    raise InputError("expected a ReplicatedMovement object")
        parts, mistakes = _path(name)
        bump(tally, "unparsable_path_segments", mistakes)
        if len(parts) == 1 and parts[0][1] is None:
            if name in values:
                _replaced(values[name], tally)
            values[name] = item
        elif parts[0][0] in RAW_BLOB_PREFERRED:
            required.add(parts[0][0])
        else:
            nested = True
            _assign(values, parts, item, tally)
    bump(tally, "raw_blobs_unavailable", len(required - written))
    if nested:
        _compact(values)
    return values


def _damage(key, value, raw, tally):
    if key in DAMAGE_FLAGS:
        key = key[1:]
    elif key == "RegionalDamage" and not raw:
        value = REGIONAL_DAMAGE_MAP.get(value, f"regional_damage__unknown_{value}")
    elif key in DAMAGE_VECTORS:
        value = parse_vector_or_none(value) or value
    elif key == "EquippableUsed" and isinstance(value, int) and not raw:
        value = dict(NetGuid=value, Name=None, ClassPath=None, Category="unknown")
    elif key in DAMAGE_BLOBS and raw:
        value["TypeName"] = key
    elif key == "DamagedBone" and raw:
        bump(tally, "damaged_bone_undecoded")
        value = None
    return key, value


def rpc_events(cols, row_indices, shot_ctx: ShotContext, tally):
    """Use the local field dictionary for ordinary calls without nested values."""
    payload = {}
    empty = collisions = 0
    function = None
    for i in row_indices:
        key = cols.ordinary_calls.get(cols.field_name[i])
        if key is None or cols.multiple[i]:
            # A later array child may affect an earlier parent. Only commit
            # counters after every member has qualified for this path.
            return _structured_rpc(cols, row_indices, shot_ctx, tally)
        if function is None:
            function = key[0]
        value = cols.typed[i]
        if value is None:
            data = cols.raw_bits[i]
            if data is None:
                empty += key[2]
                continue
            value = raw_blob(data, cols.bit_count[i])
        collisions += key[1] in payload
        payload[key[1]] = value
    if function is None:
        bump(tally, "unnamed_rpc_invocations")
    if empty:
        bump(tally, "empty_rpc_parameters", empty)
    if collisions:
        bump(tally, "rpc_param_collisions", collisions)
    return None, function, payload or None


def _structured_rpc(cols, row_indices, shot_ctx, tally):
    required = set()
    for i in row_indices:
        if cols.field_name[i] and "[" in cols.field_name[i]:
            suffix = cols.field_name[i].partition(".")[2]
            if "[" in suffix:
                required.add(suffix.partition("[")[0])
    function = None
    payload, effects, built = {}, {}, set()
    for i in row_indices:
        label = cols.field_name[i]
        if not label:
            bump(tally, "unnamed_rpc_rows")
            continue
        name, dotted, param = label.partition(".")
        if function is None:
            function = name
        item, raw = _value(cols, i, tally)
        if not dotted:
            if item is None:
                continue
            param = name
        else:
            if param in RAW_SOURCED_RPC_PARAMS.get(name, ()):
                required.add(param)
                data = cols.raw_bits[i]
                if data is not None:
                    width = cols.bit_count[i]
                    if not raw:
                        item, raw = raw_blob(data, width), True
                    if name == SHOT:
                        effects[param] = EffectBlob(bytes(data), width)
            if param in required and raw:
                built.add(param)
            if item is None:
                if param not in required:
                    bump(tally, "empty_rpc_parameters")
                continue
            if "[" in param:
                continue
            if function in DAMAGE_RPC_NAMES:
                param, item = _damage(param, item, raw, tally)
        if param in payload:
            bump(tally, "rpc_param_collisions")
        payload[param] = item
    bump(tally, "raw_blobs_unavailable", len(required - built))
    shot = None
    if function is None:
        bump(tally, "unnamed_rpc_invocations")
    elif function == SHOT:
        first = row_indices[0]
        obj = cols.obj[first]
        blobs = EffectBlobs(*(effects.get(key) for key in BLOBS))
        shot = build_shot_event(shot_ctx, cols.time_ms[first], cols.packet_id[first], cols.actor[first],
                                obj if obj >= 0 else None, cols.channel[first], payload, blobs, tally)
    return shot, function, payload or None
