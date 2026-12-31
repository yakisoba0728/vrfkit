"""Validate optional combat and ability table companions against their wire values."""
from __future__ import annotations

import math
import struct

from ..wire import (WireError, array_window, check_typed_column, exact_ref, require_vector_double,
                    same_number, vector_double)
from ._io import loads

_LIFE = ("ChangedComponent", "LifeResult", "DeltaLife", "bAliveAfterChange")
_LIFE_SLOTS = {
    "MulticastNotifyHeal.LifeChangeBySection": (1,),
    "MulticastNotifyOverhealDecay.LifeChangeBySection": (1,),
    "MulticastSectionLifeChange.LifeChangeEvents": (0,),
    "MulticastNotifyDamage_Base.LifeChangeEvents": (9, 10),
    "MulticastNotifyDamage_Point.LifeChangeEvents": (9, 10),
    "MulticastReceivePlayerTemporaryDeathEvent_Point.LifeChangeEvents": (11, 12),
}
_CLICK = "MulticastRespondToValidMapClick.WorldLocation"


def _agrees(value, expected):
    if isinstance(expected, float):
        return type(value) in (float, int) and math.isfinite(value) and same_number(value, expected)
    if type(value) is not type(expected):
        return False
    if isinstance(expected, dict):
        return value.keys() == expected.keys() and all(_agrees(value[k], v) for k, v in expected.items())
    if isinstance(expected, list):
        return len(value) == len(expected) and all(map(_agrees, value, expected))
    return value == expected


def _check(row, expected, reason):
    check_typed_column(row, "value_str", reason)
    text = row.get("value_str")
    if text is None:
        return
    try:
        if len(text) <= 16 << 20:
            value = loads(text, preserve_negative_zero=True)
            if _agrees(value, expected()):
                return
    except (KeyError, ValueError, OverflowError, struct.error):
        pass
    raise WireError(reason)


def check_omission(row, method, reason):
    if row.get("value_str") is not None and (row["bit_count"] != 9 or row["raw_bits"] != b"\0\0"):
        raise WireError(reason)
    _check(row, lambda: dict(method=method, omitted=True, arguments={}), reason)


def check_command(row, call, reason):
    """Compare only after the receiver-specific reader has checked the complete call."""
    def expected():
        result = dict(method=call["function"], arguments={arg["name"]: arg["value"] for arg in call["parameters"]})
        if call["body_bit_count"] == 9:
            result["omitted"] = True
        return result

    _check(row, expected, reason)


def _value(name, leaf):
    width, raw = leaf.width, leaf.payload
    if name in ("ChangedComponent", "Actors", "SpawnedAttributes") and width in (8, 16, 24):
        return exact_ref(raw, width)
    if name == "bAliveAfterChange" and width == 1:
        return bool(raw[0])
    if name in ("LifeResult", "DeltaLife") and width == 32:
        return struct.unpack("<f", raw)[0]
    if name in ("WorldLocation", "CurrentPathPoints"):
        return list(require_vector_double(raw, width, "vector_width", "vector_value"))
    raise WireError("unexpected array member")


def _edits(row, root, delta):
    label = row["field_name"]
    if delta is None:
        delta, trailer = array_window(row["raw_bits"], row["bit_count"], canonical=True)
        if trailer != (label == "Actors" and delta.capacity > 0 and not delta.elements):
            raise WireError("array trailer")
    if label in _LIFE_SLOTS:
        names = _LIFE
        if root is None and delta.leaves:
            root = delta.leaves[0].handle - 1
        if root not in _LIFE_SLOTS[label] or not 1 <= delta.capacity <= 4:
            raise WireError("life declaration")
    else:
        names = ("WorldLocation" if label == _CLICK else label,)
        root = row["handle"] if label == "Actors" else {"SpawnedAttributes": 54, "CurrentPathPoints": 62, _CLICK: 0}[label]
    if len(delta.leaves) != delta.elements * len(names):
        raise WireError("array size")
    if label not in ("Actors", "SpawnedAttributes") and (not delta.elements or delta.elements != delta.capacity):
        raise WireError("sparse update")
    edits, previous = [], -1
    leaves = iter(delta.leaves)
    for _ in range(delta.elements):
        fields = []
        for offset, name in enumerate(names, 1):
            leaf = next(leaves)
            if offset == 1:
                index = leaf.index
                if index <= previous:
                    raise WireError("array order")
                previous = index
            if leaf.handle != root + offset or leaf.index != index:
                raise WireError("array member")
            fields.append(dict(handle=leaf.handle, name=name, value=_value(name, leaf)))
        edits.append(dict(index=index, members=fields))
    return dict(capacity=delta.capacity, edits=edits)


def check_array(row, reason, *, root=None, delta=None):
    """Accept absent companions. Check capacity, edit order, members and signed zeros when present."""
    _check(row, lambda: _edits(row, root, delta), reason)


def check_cursor(row):
    check_typed_column(row, "value_str", "invalid cursor projection")
    if row.get("value_str") is not None:
        point, kind = vector_double(row["value_str"], row["raw_bits"], row["bit_count"])
        if row["raw_bits"] is None or point is None or kind != "typed":
            raise WireError("invalid cursor projection")


# Valplay v2 uses wire blobs for these particular receivers, even if a
# parent has no children. Unnamed and unresolved rows do not enter v2.
_GAME = "/Game/Characters/"
_NATIVE = "/Script/ShooterGame."
_ANIMATED = _NATIVE + "AnimatedZoomComponent"
_OMITTED = {
    "CallPlayerMovingInSlowField":
        _GAME + "Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production.Patch_Thorne_4_SlowField_Production_C_ClassNetCache",
    "Multicast Update Daggers":
        _GAME + "Wushu/S0/Ability_X/Comp_Wushu_X_DaggerResource.Comp_Wushu_X_DaggerResource_C_ClassNetCache",
}
_BLOBS = {
    **dict.fromkeys(_LIFE_SLOTS, _NATIVE + "DamageableComponent_ClassNetCache"),
    "MulticastReceivePlayerTemporaryDeathEvent_Point.LifeChangeEvents":
        "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache",
    _CLICK: _NATIVE + "MapTargetingStateComponent_ClassNetCache",
    "Actors": _NATIVE + "ActorListTransitionContext",
    "SpawnedAttributes": _NATIVE + "AresAbilitySystemComponent",
    "CurrentPathPoints":
        _GAME + "Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile.AIPawn_Cashew_E_SeekingTargetMissile_C",
    "CursorWorldLocation":
        _GAME + "States/ChooseMapLocationOnNavMesh_StateComponent.ChooseMapLocationOnNavMesh_StateComponent_C",
    "TransitionState": _ANIMATED,
    "CooldownOption": _ANIMATED,
    **_OMITTED,
}


def restore_blobs(batch, paths, indexes, labels, entries, values, numbers, missing, ambiguous):
    """Validate table companions before retaining the original Valplay payload."""
    import numpy as np

    halo = "UpdateHalosEvent"
    selected = np.asarray([key in _BLOBS or key == halo for key in labels], dtype=bool)[entries]
    reason = "invalid combat or ability companion"
    for i in np.flatnonzero(selected & ~missing):
        label, path = labels[entries[i]], paths[indexes[i]]
        if label == halo:
            if not path.startswith(_GAME) or not path.endswith("_PC_C_ClassNetCache"):
                continue
        elif path != _BLOBS[label]:
            continue
        raw = batch["raw_bits"][i].as_py()
        width = batch["bit_count"][i].as_py()
        if ambiguous[i] or raw is None:
            raise WireError(reason)
        if path == _ANIMATED:
            if width != 2 or type(values[i]) is not int or not 0 <= values[i] < 4 or raw != bytes([values[i]]):
                raise WireError(reason)
        else:
            row = dict(field_name=label, handle=batch["handle"][i].as_py(), bit_count=width,
                       raw_bits=raw, value_str=values[i])
            if label in _OMITTED or label == halo:
                check_omission(row, label, reason)
            elif label == "CursorWorldLocation":
                check_cursor(row)
            else:
                check_array(row, reason)
        values[i], numbers[i], missing[i] = None, False, True
