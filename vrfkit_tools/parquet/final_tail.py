"""Check optional table companions before restoring Valplay v2 wire blobs."""
from __future__ import annotations

import math
import re
import struct
from itertools import groupby
from operator import attrgetter

from ..wire import (ExactBits, InputError, WireError, check_typed_column, exact_ref, is_u32, parse_array,
                    same_number, valid_window, vector_text_matches)
from ._io import loads
from .export_scan import RELEASE_PREFIX
from .player_identity import GAME, PLAYER_STATE_GROUPS
from .property_ids import compatible_checksum
from .subjects import _CANONICAL

IGNORE = "RequestedIgnoreActors"
SLOW = "SlowTimeRequests"
PATCH = "Patch Locations_0"
FLOURISH = "BloomlineFlourishID"
ASSISTS = "MulticastNotifyDamage_Base.AssistsList"
_DEATH = "MulticastReceivePlayerTemporaryDeathEvent_"
ORIGIN = _DEATH + "Base.DamageOrigin"
INSTIGATOR = _DEATH + "Point.EventInstigator"
CAUSER = _DEATH + "Point.DamageCauser"
_CACHE = "_ClassNetCache"
_BOMB = (GAME[0] + _CACHE,)
_MANAGER = "/Script/ShooterGame.EffectManagerComponent"
_SYSTEM = "AbilitySystemComp"
_VECTOR = re.compile(r"ServerActiveEffects\[[0-9]+\]\.VectorValues")
_RULES = {
    IGNORE: (1063739204, (4,), (
        "/Script/ShooterGame.FiniteSpeedMovementComponent",
        "/Script/ShooterGame.PrecalculatedProjectileMovementComponent",
        "/Game/Characters/Components/Comp_Projectile_FloatCurveMovement.Comp_Projectile_FloatCurveMovement_C")),
    SLOW: (3189510968, (111, 118, 125, 126, 130, 133, 134, 137, 140), GAME),
    INSTIGATOR: (1742375094, (22,), _BOMB),
    CAUSER: (723458155, (22,), _BOMB),
    PATCH: (3532098156, (32,), (
        "/Game/Characters/AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch.Patch_Aggrobot_C_ExplodeyPatch_C",)),
    ORIGIN: (3682093735, (21,), tuple(path + _CACHE for path in GAME)),
    ASSISTS: (785905880, (0,), ("/Script/ShooterGame.DamageableComponent_ClassNetCache",)),
    FLOURISH: (4121379640, (27,), PLAYER_STATE_GROUPS),
    None: (None, (11, 12, 54, 61), (_SYSTEM,)),
}
_SLOW_MEMBERS = {
    1: ("TimeSlowGoal_3_", 1983026890), 2: ("TimeSlowRemaining_13_", 1653423063),
    3: ("TimeSlowSpeed_9_", 2068481206), 4: ("Requestor_12_", 2720788154),
}


def _require(condition):
    if not condition:
        raise WireError("table_companion")


def _number(shown, value):
    _require(type(shown) in (int, float) and math.isfinite(value) and same_number(shown, value))


def _point(leaf, shown):
    _require(leaf.width == 192 and type(shown) is list and len(shown) == 3)
    for axis, word, value in zip(shown, struct.unpack("<3Q", leaf.payload), struct.unpack("<3d", leaf.payload)):
        if math.isfinite(value):
            _number(axis, value)
        else:
            _require(axis == {"nonfinite_bits": f"0x{word:016x}"})


def _member(leaf, label, value, root, parent, assists):
    offset = leaf.handle - parent
    if root == SLOW:
        _require(offset in _SLOW_MEMBERS and isinstance(label, str))
        prefix, checksum = _SLOW_MEMBERS[offset]
        _require(re.fullmatch(prefix + "[A-Fa-f0-9]{32}", label) and compatible_checksum(label, "TArray") == checksum)
        if offset < 4:
            _require(leaf.width == 32)
            return _number(value, struct.unpack("<f", leaf.payload)[0])
    elif root == ASSISTS:
        _require(1 <= offset <= len(assists) and label == assists[offset - 1])
        if offset == 1:
            _require(leaf.width == 5 and is_u32(value) and 1 <= value <= 15 and leaf.payload[0] == value)
            return
    else:
        _require(offset == 1 and label == (root or "SpawnedAttributes"))
        if root == PATCH:
            return _point(leaf, value)
    _require(is_u32(value) and value == exact_ref(leaf.payload, leaf.width))


def _delta(row, parent, assists=()):
    text = row["value_str"]
    _require(len(text) <= 16 << 20)
    data = loads(text, preserve_negative_zero=True)
    delta = parse_array(row["raw_bits"], row["bit_count"], canonical=True)
    # These declarations allow a clear or one or more edits. None has a
    # positive-capacity, resize-only encoding.
    _require(delta.capacity == 0 or delta.elements > 0)
    _require(type(data) is dict and data.keys() == {"capacity", "edits"}
             and is_u32(data["capacity"]) and data["capacity"] == delta.capacity
             and type(data["edits"]) is list and len(data["edits"]) == delta.elements)
    if row["field_name"] is None:
        _require(delta.capacity == delta.elements == 1)
    if assists:
        _require(1 <= delta.capacity <= 4 and delta.elements == delta.capacity)
    groups = groupby(delta.leaves, attrgetter("index"))
    last = -1
    for edit in data["edits"]:
        index, group = next(groups, (None, ()))
        _require(index is not None and index > last and type(edit) is dict and edit.keys() == {"index", "members"}
                 and is_u32(edit["index"]) and edit["index"] == index and type(edit["members"]) is list)
        leaves = list(group)
        _require(len(leaves) == len(edit["members"]) and (not assists or len(leaves) == len(assists)))
        last, handle = index, parent
        for leaf, member in zip(leaves, edit["members"]):
            _require(leaf.handle > handle and type(member) is dict and member.keys() == {"handle", "name", "value"}
                     and is_u32(member["handle"]) and member["handle"] == leaf.handle)
            _member(leaf, member["name"], member["value"], row["field_name"], parent, assists)
            handle = leaf.handle


def check_assists(row, version, parent):
    from .damage_arrays import members

    check_typed_column(row, "value_str", "damage_typed_column")
    if row.get("value_str") is not None:
        try:
            _delta(row, parent, tuple(name for name, _ in members(version)))
        except InputError as exc:
            raise WireError("damage_typed_column") from exc


def _origin(row):
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    width = bits.read(6)
    _require(1 <= width <= 53 and bits.read(1))
    sign = 1 << (width - 1)
    axes = [(bits.read(width) ^ sign) - sign for _ in range(3)]
    bits.finish()
    bits.check_padding()
    _require(max((x if x >= 0 else ~x).bit_length() + 1 for x in axes) == width
             and vector_text_matches(row["value_str"], tuple(x / 100 for x in axes)))


def _check(row, build):
    name, handle = row["field_name"], row["handle"]
    raw, width = row["raw_bits"], row["bit_count"]
    _require(valid_window(raw, width))
    if name in (INSTIGATOR, CAUSER) or (name is None and handle != 54):
        check_typed_column(row, "value_i64", "reference_projection", expected=exact_ref(raw, width))
        return
    check_typed_column(row, "value_str", "table_companion")
    if name == FLOURISH:
        _require(width == 328 and raw[:4] == b"%\0\0\0" and not raw[-1] and _CANONICAL.fullmatch(raw[4:-1])
                 and row["value_str"] == '{"redacted":true}')
    elif name == ORIGIN:
        _origin(row)
    elif name == ASSISTS:
        from .damage_calls import DIRECT, _signature

        _require(isinstance(build, str) and build.startswith(RELEASE_PREFIX))
        version = build.removeprefix(RELEASE_PREFIX)
        slots, _, _ = _signature(DIRECT, version)
        check_assists(row, version, slots["AssistsList"][0])
    elif name is not None and _VECTOR.fullmatch(name):
        from .continuous_effects import pairs

        pairs(row, "VectorValues", 14, empty=True)
    else:
        _delta(row, handle)


def _rule(name):
    if name and _VECTOR.fullmatch(name):
        return None, (13,), (_MANAGER,)
    return _RULES.get(name)


def restore(batch, paths, indexes, labels, entries, values, missing, build):
    """Preserve the old BitCount/Data representation only for verified companions."""
    import numpy as np

    rules = [_rule(name) for name in labels]
    selected = np.asarray([bool(rule) for rule in rules])[entries] & ~missing
    for i in np.flatnonzero(selected):
        crc, handles, receivers = rules[entries[i]]
        if paths[indexes[i]] not in receivers:
            continue
        row = batch.slice(int(i), 1).to_pylist()[0]
        if row["handle"] not in handles:
            continue
        if "compatible_checksum" in row and row["compatible_checksum"] != crc:
            raise InputError("unexpected table companion declaration")
        _check(row, build)
        values[i], missing[i] = None, True
