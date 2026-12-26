"""Assemble the property and RPC shapes consumed by valplay."""

from __future__ import annotations

import base64
import re
from functools import lru_cache

from atomic_io import strict_json_loads
from bundle_packets import FieldColumns
from bundle_shots import (EffectBlob, EffectBlobs, ShotContext, build_shot_event,
                          bump, parse_vector_or_none)
from export_scan import declaration_groups
from wire_bits import MAX_ELEMENTS

# Array fields whose consumer bit-decodes the blob itself (valplay's
# collect_round_infos skips a non-dict), mapped to the TypeName the reference
# labels it with; the general rule keeps the decoded elements instead
# (CombatReport's `Rounds` needs them). The raw-blob rule, here and in
# `RAW_SOURCED_RPC_PARAMS`: built from raw_bits whenever the row has them,
# typed or not (`_get_value` reports raw only when every typed column is null).
RAW_BLOB_PREFERRED = {
    "RoundInfos": "TArray<FAresPlayerRoundInfo>",
}

# The two damage RPCs by function name.
DAMAGE_RPC_NAMES = frozenset({
    "MulticastNotifyDamage_Point",
    "MulticastNotifyDamage_Base",
})

# Damage RPC parameters the reference bundle emits as labelled blobs, and
# rpc_received keeps as blobs, although the parser types them (ObjectNetGuid).
DEATH_MONTAGE_BLOB_PARAMS = frozenset({
    "DeathMontageEffectOverride",
    "DeathMontageEffectOverrideContext",
})

# RPC parameters built from raw_bits by the raw-blob rule, so typing one
# upstream cannot swap its blob for a value its consumer cannot read: the shot
# effect arrays (`_decode_effect_elements` needs the exact window), a damage
# RPC's LifeChangeEvents (valplay's `_decode_remaining_hp` reads only bits)
# and the death-montage pair. valplay reads either shape of its other
# RETAINED_RAW_BLOB_KEYS.
RAW_SOURCED_RPC_PARAMS = {
    "ReplayPlayContinuousEffectAtLocation":
        frozenset({"FloatValues", "ObjectValues", "VectorValues"}),
    **dict.fromkeys(DAMAGE_RPC_NAMES,
                    DEATH_MONTAGE_BLOB_PARAMS | {"LifeChangeEvents"}),
}


# Replicated properties whose "(x,y,z)" value_str the reference emits as
# {x, y, z}. Listed by name, never sniffed: a value
# that merely looks like a vector is not evidence that it is one.
VECTOR_PROPERTIES = frozenset({
    "ReplicatedGravityDirection",
})


# Replicated properties the parser writes as a JSON object in value_str
# (FRepMovement fits no single column), listed by name: the overlay's only
# RepMovement name. Passed through untouched; `location` is in world units,
# and an export carrying location/100 is regenerated, never rescaled.
JSON_OBJECT_PROPERTIES = frozenset({
    "ReplicatedMovement",
})


# Damage RPC parameters carrying an FVector_NetQuantize* payload: DamageOrigin
# on the shared damage base, the four impact fields on point damage only.
DAMAGE_VECTOR_PARAMS = frozenset({
    "DamageOrigin",
    "DamageImpactLocation",
    "DamageImpactBoneRelativeLocation",
    "DamageDirection",
    "DamageImpactNormal",
})


# EAresRegionalDamage: the four observed strings match the reference; the
# three sentinels follow their rule ("_" before each capital, lowercase).
REGIONAL_DAMAGE_MAP = {
    0: "regional_damage__normal",
    1: "regional_damage__headshot",
    2: "regional_damage__legshot",
    3: "regional_damage__region_count",     # derived
    4: "regional_damage__invalid__radial",  # derived
    5: "regional_damage__invalid",
    6: "regional_damage__count_plus_one",   # derived
}


# Nested path parser: "Rounds[0].Reports[1].Interactions[2].DamageDealt"
# -> [("Rounds", 0), ("Reports", 1), ("Interactions", 2), ("DamageDealt", None)]
_PATH_RE = re.compile(r'([A-Za-z_][A-Za-z0-9_]*)(?:\[(\d+)\])?')


# Combat report leaf labels
#
# The parser labels each flattened array leaf with the name the replay
# declares, wrong for this bundle twice over: compute_metrics.py reads the
# reference's names (the wire spells six differently, e.g. bDidKill and
# Riot's DamageRecieved), and declared names repeat within one element
# (HUDConfig at eight positions: keyed by name, 3,405 of 02d4d478's 20,298
# payload paths would merge). Resolve handles through this replay's declarations
# to the reference's member names; unknown members remain `_h{handle}`.
COMBAT_REPORT_GROUP = "CombatReportComponent"
TAG_GROUP = "NetworkGameplayTagNodeIndex"

# Legacy handle -> the member name the reference format uses. Leaf handles only: the
# containers (4 Reports, 10 Interactions, 26 DealtInteractions,
# 61 ReceivedInteractions, 44/79 Regions) keep the parser's schema names.
COMBAT_REPORT_REFERENCE_NAMES = {
    3: "RoundNumber",              # wire: RoundNum
    5: "RoundNumber",
    11: "Subject",                 # wire: ParticipantSubject
    12: "Team",                    # wire: ParticipantTeamName
    13: "CharacterIcon",           # wire: ParticipantCharacterIcon
    18: "DamageDealt",
    19: "HitsDealt",
    20: "DamageReceived",          # wire: DamageRecieved (Riot's typo)
    21: "HitsReceived",            # wire: HitsRecieved (Riot's typo)
    22: "DidKill",                 # wire: bDidKill
    23: "AssistType",
    24: "KillerPlayerState",       # wire: ParticipantsKillerState
    25: "WasKiller",               # wire: bWasKiller
    45: "Region",
    46: "Hits",
    47: "Damage",
    48: "IsWallPen",               # wire: bIsWallPen
    49: "IsKill",                  # wire: bIsKill
    50: "DestroyedArmor",
    80: "Region",
    81: "Hits",
    82: "Damage",
    83: "IsWallPen",               # wire: bIsWallPen
    84: "IsKill",                  # wire: bIsKill
    85: "DestroyedArmor",
    96: "CombatReportIndex",
    98: "ResurrectorPlayerState",
    103: "Died",                   # wire: bDied
}


# Sub-array container handles: such a row already carries the walker's schema
# name, the reference's spelling, and is left alone.
COMBAT_REPORT_CONTAINER_HANDLES = frozenset({4, 10, 26, 44, 61, 79})


COMBAT_REPORT_WIRE_NAMES = {name: name for name in COMBAT_REPORT_REFERENCE_NAMES.values()}
COMBAT_REPORT_WIRE_NAMES.update({
    "DamageIcon": "DamageIcon",
    "RoundNum": "RoundNumber", "ParticipantSubject": "Subject",
    "ParticipantTeamName": "Team", "ParticipantCharacterIcon": "CharacterIcon",
    "DamageRecieved": "DamageReceived", "HitsRecieved": "HitsReceived",
    "bDidKill": "DidKill", "ParticipantsKillerState": "KillerPlayerState",
    "bWasKiller": "WasKiller", "bIsWallPen": "IsWallPen", "bIsKill": "IsKill",
    "bDied": "Died",
})
COMBAT_REPORT_CONTAINER_NAMES = frozenset({
    "Reports", "Interactions", "DealtInteractions", "ReceivedInteractions", "Regions",
})


def declared_names(manifest: dict, *, include_tags=False) -> dict[str, dict[int, str]]:
    """Resolve the handles used by combat reports and optionally gameplay tags.

    Legacy exports can omit declarations. An ambiguous declaration cannot
    safely use the legacy table since adding a member shifts later handles.
    """
    names = {}
    if manifest.get("net_field_export_groups") is None:
        return names
    for path, fields in declaration_groups(manifest, allow_missing_fields=True):
        if COMBAT_REPORT_GROUP not in path and not (include_tags and path == TAG_GROUP):
            continue
        if path in names:
            raise ValueError(f"duplicate declaration for {path}")
        table = names[path] = {}
        for field in fields:
            handle, name = field.get("handle"), field.get("name")
            if type(handle) is not int or not 0 <= handle < 1 << 32 or handle in table:
                raise ValueError(f"invalid or repeated handle in {path}")
            if not isinstance(name, str) and (name is not None or path == TAG_GROUP):
                raise ValueError(f"invalid name in {path}")
            table[handle] = (name if path == TAG_GROUP else
                             COMBAT_REPORT_WIRE_NAMES.get(name, f"_h{handle}"))
    return names


def combat_report_leaf_name(group_path: str, field_name: str, handle,
                             declared_names=None) -> str:
    """Normalize regional containers and resolve the leaf's reference name.

    Synthesized raw tails and depth-limit container rows keep their leaf label.
    """
    if not group_path or COMBAT_REPORT_GROUP not in group_path:
        return field_name
    if not field_name.startswith("Rounds["):
        return field_name
    # The schema may use the wire's container spelling; the bundle has always
    # called both regional arrays Regions, independently of their handles.
    regional_layout = ".RegionalDamageInteractions[" in field_name
    field_name = field_name.replace(".RegionalDamageInteractions[", ".Regions[")
    if field_name.endswith(".RegionalDamageInteractions"):
        field_name = field_name[:-len("RegionalDamageInteractions")] + "Regions"
    head, dot, leaf = field_name.rpartition(".")
    if not dot:
        return field_name
    if leaf == "_raw" or leaf in COMBAT_REPORT_CONTAINER_NAMES:
        return field_name
    if declared_names is not None and group_path in declared_names:
        name = declared_names[group_path].get(handle, f"_h{handle}")
    elif regional_layout:
        # These rows name a newer regional layout even when the manifest lacks
        # descriptors. Never assign an old handle's meaning to its shifted leaf.
        name = COMBAT_REPORT_WIRE_NAMES.get(leaf, f"_h{handle}")
    else:
        if handle in COMBAT_REPORT_CONTAINER_HANDLES:
            return field_name
        name = COMBAT_REPORT_REFERENCE_NAMES.get(handle, f"_h{handle}")
    return head + dot + name


# Field rows -> nested payloads
def _bool_property_name(field_name: str) -> str:
    """Strip the 'b' of a boolean property name ('bUltimateActive' ->
    'UltimateActive'), as the reference format does and compute_metrics.py expects."""
    if field_name.startswith('b') and len(field_name) > 1 and field_name[1].isupper():
        return field_name[1:]
    return field_name


@lru_cache(maxsize=4096)
def _parse_field_path_cached(path: str):
    """Parse one path: `(parts, unparsable_segment_count)`, memoised (a
    replay's ~520k parses cover a few thousand distinct paths). The caller
    bumps the tally on every call, so cache hits cannot under-count."""
    parts = []
    unparsable = 0
    for seg in path.split('.'):
        m = _PATH_RE.fullmatch(seg)
        if m:
            name = m.group(1)
            idx = int(m.group(2)) if m.group(2) is not None else None
            if idx is not None and idx >= MAX_ELEMENTS:
                raise ValueError("fields.parquet array index exceeds the wire limit")
            parts.append((name, idx))
        else:
            # Bare handle numbers ("248") and Blueprint names with spaces are
            # literal keys; a bracket means unread subscripts, and is counted.
            if '[' in seg or ']' in seg:
                unparsable += 1
            parts.append((seg, None))
    return tuple(parts), unparsable


@lru_cache(maxsize=4096)
def _container_names(path: str) -> tuple:
    """Every prefix of `path` ending at a '[': the containers its row implies."""
    return tuple(path[:i] for i, c in enumerate(path) if c == '[')


def _parse_field_path(path: str, tally=None):
    """Parse a dot-separated field path with optional array indices."""
    parts, unparsable = _parse_field_path_cached(path)
    if unparsable:
        bump(tally, "unparsable_path_segments", unparsable)
    return list(parts)


class _InjectedIndex(int):
    """A synthetic array label, distinct from a real Index of the same value."""


class _Node(dict):
    """A dict `_set_nested` built to hold rows' members. The type tells it
    from a row's own dict value (a raw blob, a vector): a row replacing
    members restructures the key, one replacing a value overwrites it."""

    __slots__ = ()


def _count_overwrite(tally, previous) -> None:
    """Count a row's value replacing `previous`, something already present,
    under the one reason that describes it: members `_set_nested` built (a
    `_Node` or an array) are a shape conflict, any row's own value, typed or
    a raw blob, a same-named overwrite. An empty `_Node` is an array filler
    and holds nothing."""
    if isinstance(previous, (_Node, list)):
        if previous:
            bump(tally, "payload_shape_conflicts")
    else:
        bump(tally, "property_key_collisions")


def _set_nested(root: dict, parts: list, value, tally=None):
    """Set `value` at `parts` (a parsed flat path such as
    'Rounds[0].Reports[0].DamageDealt') in a nested dict/list payload.

    Arrays grow with None/_Node fillers, and each element gets an 'Index'
    equal to its subscript, as in the reference (compute_metrics dedups on
    it). A replacement counts once: rows disagreeing about a key's shape
    ('Foo' scalar, 'Foo.Bar' nested) are `payload_shape_conflicts`, a value
    landing on another row's value (a raw blob included)
    `property_key_collisions`. A deeper row reaching a row's own dict value,
    or a real `Index` row replacing the injected one, loses nothing.
    """
    obj = root
    last = len(parts) - 1
    for i, (name, idx) in enumerate(parts):
        is_last = i == last
        if idx is not None:
            arr = obj.setdefault(name, [])
            if not isinstance(arr, list):
                bump(tally, "payload_shape_conflicts")
                arr = obj[name] = []
            while len(arr) <= idx:
                arr.append(None if is_last else _Node())
            if is_last:
                if arr[idx] is not None:
                    _count_overwrite(tally, arr[idx])
                arr[idx] = value
            else:
                if not isinstance(arr[idx], dict):
                    if arr[idx] is not None:
                        bump(tally, "payload_shape_conflicts")
                    arr[idx] = _Node()
                if "Index" not in arr[idx]:
                    arr[idx]["Index"] = _InjectedIndex(idx)
                obj = arr[idx]
        elif is_last:
            if name in obj and not isinstance(obj[name], _InjectedIndex):
                _count_overwrite(tally, obj[name])
            obj[name] = value
        else:
            nxt = obj.setdefault(name, _Node())
            if not isinstance(nxt, dict):
                bump(tally, "payload_shape_conflicts")
                nxt = obj[name] = _Node()
            obj = nxt


def _drop_padding_elements(node):
    """Remove the empty `_Node` fillers `_set_nested` appends to reach a
    sparse index: compute_metrics sorts `{t["Index"]: t for t in teams}`,
    which a filler's None key breaks. A genuine element carries at least its
    `Index`; `None` fillers in scalar arrays stay (the position IS the index).
    """
    if isinstance(node, dict):
        for value in node.values():
            _drop_padding_elements(value)
    elif isinstance(node, list):
        node[:] = [e for e in node if e or not isinstance(e, _Node)]
        for value in node:
            _drop_padding_elements(value)
    return node


def _get_value(typed, multiple, row_raw, row_bits, tally=None):
    """Count conflicting columns only on rows the consumer actually visits."""
    if multiple:
        bump(tally, "multi_typed_rows")
    if typed is not None:
        return typed, False
    if row_raw is not None:
        return raw_blob(row_raw, row_bits), True
    return None, False


def raw_blob(row_raw, row_bits) -> dict:
    """The {BitCount, Data} blob of one row's raw bits, as the reference format
    has it. The one builder, so the key order (part of the bytes) has one source;
    a caller that labels the blob adds `TypeName` after these two."""
    if not isinstance(row_raw, (bytes, bytearray, memoryview)):
        raise ValueError("fields.parquet column 'raw_bits' must contain binary values")
    if row_bits is None:
        raise ValueError("fields.parquet column 'bit_count' is null for a raw blob")
    return {"BitCount": row_bits,
            "Data": base64.b64encode(row_raw).decode('ascii')}


def _count_unbuilt_blobs(blob_state, tally) -> None:
    """Count the raw-sourced fields one event needed and did not get.

    `blob_state` maps each raw-sourced field the event touched (container row
    or decoded member) to whether its blob was built. Counted per event and
    field, so members arriving without their blob count once.
    """
    if not blob_state:
        return
    unbuilt = sum(1 for built in blob_state.values() if not built)
    if unbuilt:
        tally.bump("raw_blobs_unavailable", unbuilt)


def to_package_path(class_path: str) -> str:
    """Drop the `.ClassName_C` suffix, leaving the package path the
    reference's replication_class_path has: valplay's ability_usage and
    ability_detail key on `path.split("/")[-1]`."""
    slash = class_path.rfind("/")
    tail = class_path[slash + 1:]
    if "." not in tail:
        return class_path
    return class_path[: slash + 1] + tail.split(".", 1)[0]


# RPC parameter normalization
#: Damage RPC booleans the reference format spells without vrfkit's 'b' prefix.
_DAMAGE_PARAM_RENAMES = {
    "bDamageKilledTarget": "DamageKilledTarget",
    "bAliveAfterDamage": "AliveAfterDamage",
    "bIsWallPenetration": "IsWallPenetration",
    "bEquippableUsedZoomed": "EquippableUsedZoomed",
    "bEquippableUsedInFocusMode": "EquippableUsedInFocusMode",
}


def _rpc_param_pair(rpc_name: str, param: str, value, is_raw: bool,
                    tally=None) -> tuple | None:
    """Rename/reshape one RPC parameter to the reference format as
    ``(name, value)``; None drops it.

    Decoded array-child rows (`Name[...]`) are dropped for every RPC: the
    parent parameter's blob carries them, and a child arriving without its blob
    is counted by `rpc_events`. Only the damage RPCs are reshaped.
    """
    if "[" in param:
        return None
    if rpc_name not in DAMAGE_RPC_NAMES:
        return param, value

    out_name = _DAMAGE_PARAM_RENAMES.get(param, param)
    if param == "RegionalDamage" and not is_raw:
        value = REGIONAL_DAMAGE_MAP.get(value, f"regional_damage__unknown_{value}")
    elif param in DAMAGE_VECTOR_PARAMS:
        # Quantized vectors as "(x,y,z)"; the reference emits {x, y, z}. An
        # unparseable one stays as it came: visibly absent beats a zero vector.
        parsed = parse_vector_or_none(value)
        if parsed is not None:
            value = parsed
    elif param == "EquippableUsed":
        # The reference's ValorantEquippable shape, Name/ClassPath null (a
        # weapon instance has no NetGuidCache path; valplay resolves it from
        # actor_spawned); an undecoded value passes its bits through.
        if isinstance(value, int) and not is_raw:
            value = {
                "NetGuid": value,
                "Name": None,
                "ClassPath": None,
                "Category": "unknown",
            }
    elif param == "LifeChangeEvents" or param in DEATH_MONTAGE_BLOB_PARAMS:
        # The reference's labelled blob; the RPC loop builds it from raw_bits
        # typed or not, so `is_raw` means "the blob exists". Exact names: a
        # prefix match would also catch the 1-bit ...IsQueued bool.
        if is_raw and isinstance(value, dict):
            value["TypeName"] = param
    elif param == "DamagedBone" and is_raw:
        # Typed on every measured _Point row. A raw one is null and counted,
        # never rendered from the bytes: valplay's
        # `_bone_region` files None under "other" but raises on a dict.
        bump(tally, "damaged_bone_undecoded")
        value = None
    return out_name, value


def _indexed_containers(names, row_indices) -> set | None:
    """Container rows' names: a row ("Rounds", "Sel[1].Att") arrives beside its
    decoded elements, before or after them; every prefix ending at a '[' names
    one, and the payload pass skips it at any depth."""
    found = None
    for ri in row_indices:
        fn = names[ri]
        if fn and '[' in fn:
            if found is None:
                found = set()
            found.update(_container_names(fn))
    return found


def _publish_preferred_blob(payload, blob_state, name, value, is_raw, raw, bits, tally):
    """One RAW_BLOB_PREFERRED row: publish its blob, or stand in for it."""
    # A second row of this name replaces the first one's blob or
    # stand-in below, or is dropped behind its blob.
    if name in payload:
        tally.bump("property_key_collisions")
    if raw is not None:
        blob = value if is_raw else raw_blob(raw, bits)
        blob["TypeName"] = RAW_BLOB_PREFERRED[name]
        payload[name] = blob
        blob_state[name] = True
    else:
        # Counted when the event is complete; a typed value goes
        # in the blob's place (skipped visibly) unless one was built.
        blob_state.setdefault(name, False)
        if value is not None and not blob_state[name]:
            payload[name] = value


def property_payload(cols, row_indices, tally, gp, combat_report_names):
    """Build a non-flat property payload, including all collision and blob accounting."""
    report = COMBAT_REPORT_GROUP in gp
    col_fn = cols.field_name
    col_handle = cols.handle
    col_bits = cols.bit_count
    col_raw = cols.raw_bits
    typed, multiple = cols.typed, cols.multiple

    indexed_names = _indexed_containers(col_fn, row_indices)
    needs_padding_check = False
    payload = {}
    blob_state = {}  # {RAW_BLOB_PREFERRED name: blob built?}
    for ri in row_indices:
        fn = col_fn[ri]
        if not fn:
            tally.bump("unnamed_property_rows")
            continue
        value, is_raw = _get_value(
            typed[ri], multiple[ri], col_raw[ri], col_bits[ri], tally
        )
        if fn in RAW_BLOB_PREFERRED:
            _publish_preferred_blob(payload, blob_state, fn, value, is_raw,
                                    col_raw[ri], col_bits[ri], tally)
            continue
        # A container is skipped raw or typed: its elements carry the data.
        if indexed_names is not None and fn in indexed_names:
            continue
        if value is None and not is_raw:
            tally.bump("empty_property_rows")
            continue

        # See "Combat report leaf labels".
        if report:
            fn = combat_report_leaf_name(gp, fn, col_handle[ri], combat_report_names)

        if cols.has_bool[ri]:
            fn = _bool_property_name(fn)

        if fn in VECTOR_PROPERTIES and isinstance(value, str):
            parsed_vec = parse_vector_or_none(value)
            if parsed_vec is not None:
                value = parsed_vec
        elif fn in JSON_OBJECT_PROPERTIES and isinstance(value, str):
            # A value that will not parse is a parser bug: it stops the run.
            value = strict_json_loads(value)
            if not isinstance(value, dict):
                raise ValueError(f"expected a JSON object for {fn}")

        # Either bracket can signal an unread subscript, even on a literal key.
        parts = _parse_field_path(fn, tally) if "." in fn or "[" in fn or "]" in fn else None
        if parts is None or (len(parts) == 1 and parts[0][1] is None):
            bare_name = fn if parts is None else parts[0][0]
            # Struct members and static-array elements share a name only
            # `handle` tells apart, so a repeat is a different property
            # (most collisions); keyed by name anyway,
            # as valplay consumes names.
            if bare_name in payload:
                _count_overwrite(tally, payload[bare_name])
            payload[bare_name] = value
        elif parts[0][0] in RAW_BLOB_PREFERRED:
            # A decoded member of a raw-blob field is not published (the
            # blob carries it), so one whose event built no blob is a loss.
            blob_state.setdefault(parts[0][0], False)
        else:
            needs_padding_check = True
            _set_nested(payload, parts, value, tally)

    _count_unbuilt_blobs(blob_state, tally)
    # Only a nested assignment can introduce an artificial filler.
    if needs_padding_check:
        _drop_padding_elements(payload)

    return payload


def _expected_blobs(names, row_indices) -> dict:
    """{parent parameter: False} for every decoded array child, pre-scanned so a
    parent row before or after its children marks the same state."""
    expected = {}
    for ri in row_indices:
        fn = names[ri]
        if fn is not None and "[" in fn:
            _, dot, param = fn.partition(".")
            if dot and "[" in param:
                expected.setdefault(param.split("[", 1)[0], False)
    return expected


def _source_blob(cols, ri, name, sourced, param, value, is_raw, effect_blobs, blob_state):
    """The RAW_BLOB_PREFERRED rule for `RAW_SOURCED_RPC_PARAMS`: (value,
    is_raw), noting in `blob_state` which blobs were built."""
    if param in sourced:
        raw = cols.raw_bits[ri]
        if raw is None:
            # Counted when the invocation is complete.
            blob_state.setdefault(param, False)
        else:
            bits = cols.bit_count[ri]
            if not is_raw:
                value = raw_blob(raw, bits)
            if name == "ReplayPlayContinuousEffectAtLocation":
                effect_blobs[param] = EffectBlob(bytes(raw), bits)
            is_raw = True
            blob_state[param] = True
    elif "[" in param:
        member_of = param.split("[", 1)[0]
        if member_of in sourced:
            # A decoded member, dropped by `_rpc_param_pair`
            # because the blob carries it: the blob is expected.
            blob_state.setdefault(member_of, False)
    return value, is_raw


def rpc_events(cols: FieldColumns, row_indices: list, shot_ctx: ShotContext,
                tally) -> tuple:
    """Return (shot event or None, RPC name, payload).

    A group of only unnamed rows cannot name its function, so it is dropped
    whole. Within a call, count collisions after parameter name normalization.
    """
    col_fn = cols.field_name
    col_bits = cols.bit_count
    col_raw = cols.raw_bits
    typed, multiple = cols.typed, cols.multiple

    rpc_name = None
    payload = {}
    effect_blobs = {}  # shot array parameter -> EffectBlob
    blob_state = _expected_blobs(col_fn, row_indices)  # {raw-sourced parameter: blob built?}
    for ri in row_indices:
        fn = col_fn[ri]
        if not fn:
            tally.bump("unnamed_rpc_rows")
            continue
        name, dot, param = fn.partition(".")
        if not dot:
            param = None
        if rpc_name is None:
            rpc_name = name
        value, is_raw = _get_value(
            typed[ri], multiple[ri], col_raw[ri], col_bits[ri], tally
        )
        if param is None:
            # The function row itself: a zero-parameter RPC, or the whole
            # unbound parameter block as bits, kept
            # under the function's name (vrfkit-only), so "payload: null"
            # means only "no parameters".
            if value is not None:
                if name in payload:
                    tally.bump("rpc_param_collisions")
                payload[name] = value
            continue
        # `_get_value` ran above, so multi_typed_rows still sees the row.
        sourced = RAW_SOURCED_RPC_PARAMS.get(name)
        if sourced is not None:
            value, is_raw = _source_blob(cols, ri, name, sourced, param, value, is_raw,
                                         effect_blobs, blob_state)
        if param in blob_state and is_raw and isinstance(value, dict):
            blob_state[param] = True
        if value is None and not is_raw:
            if param not in blob_state:
                tally.bump("empty_rpc_parameters")
            continue
        if rpc_name in DAMAGE_RPC_NAMES:
            param_out = _rpc_param_pair(rpc_name, param, value, is_raw, tally)
        else:
            param_out = None if "[" in param else (param, value)
        if param_out is not None:
            k, v = param_out
            if k in payload:
                tally.bump("rpc_param_collisions")
            payload[k] = v

    _count_unbuilt_blobs(blob_state, tally)

    if rpc_name is None:
        tally.bump("unnamed_rpc_invocations")
        return None, None, None

    shot = None
    if rpc_name == "ReplayPlayContinuousEffectAtLocation":
        # No blob guard: an effect with only scalar params is still a shot,
        # as in the reference.
        first = row_indices[0]
        obj = cols.obj[first]
        shot = build_shot_event(
            shot_ctx, cols.time_ms[first], cols.packet_id[first], cols.actor[first],
            None if obj < 0 else obj, cols.channel[first], payload,
            EffectBlobs(*map(effect_blobs.get, (
                "FloatValues", "ObjectValues", "VectorValues"))),
            tally=tally,
        )

    return shot, rpc_name, payload or None
