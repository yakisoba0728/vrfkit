"""Verify optional economy, inventory and round companions from their raw witnesses."""
from __future__ import annotations

import re

from ..wire import (ExactBits, WireError, array_window, check_typed_column, exact_ref, is_u32,
                    same_number, valid_window)
from ..wire.decode import decode_exact
from .builds import CNC, GAME_STATES, INVENTORY, SHOOTER, TEAM_STATE
from .columnar import text_predicate
from .json_io import strict_json_loads

_INFO = SHOOTER + "OwnerExclusivePlayerInfo"
_MATCH = "MulticastEndRound.TeamsOnMatchPoint"
_WORD = re.compile(r"TrackedRewards\[([0-6])\]\.Rewards")
_ROUNDS = ("RoundNumber", "StartOfRoundMoney", "StartOfRoundLoadoutValue",
           "EndOfRoundMoney", "EndOfRoundLoadoutValue")
_REWARDS = ("Rewards",) * 9 + ("RewardName", "LocalizedRewardName", "InstancesOfReward",
                               "RewardGrantStrategy", "Source")
_ARRAYS = {
    "RoundInfos": ((_INFO,), (39, 42), 2783881932),
    "TrackedRewards": ((_INFO,), (18, 21), 976048801),
    "MultiContents": ((SHOOTER + "MultiItemSlot",), (1,), 3216223256),
    "SlotModifiers": ((INVENTORY,), (25, 26), 94312920),
    "AuthPlayspaces": ((SHOOTER + "PlayspaceComponent",), (2,), 3019321445),
    "TeamPlayerStates": ((TEAM_STATE,), (14,), 980191012),
    _MATCH: (tuple(path + CNC for path in GAME_STATES), (14,), 3749552011),
    "TeamsOnMatchPoint": (GAME_STATES, (92, 99, 111), 2574452279),
}
_OMITTED = {
    "MulticastBeep": ("/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache", 1),
    "PlayDoorSounds": ("/Game/Interactable/WindowShield.WindowShield_C_ClassNetCache", 3),
    "OnDie": ("/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C_ClassNetCache", 1),
}


def _same(actual, expected):
    # A JSON true is never a transmitted integer. FText doubles can be
    # rendered as whole numbers, including negative zero.
    if type(expected) is float:
        return type(actual) in (int, float) and same_number(actual, expected)
    if type(actual) is not type(expected):
        return False
    if isinstance(expected, dict):
        return actual.keys() == expected.keys() and all(_same(actual[k], v) for k, v in expected.items())
    if isinstance(expected, list):
        return len(actual) == len(expected) and all(_same(a, b) for a, b in zip(actual, expected))
    return actual == expected


def _compare(text, expected, reason):
    if len(text) > 16 << 20:
        raise WireError(reason)
    actual = strict_json_loads(text, WireError, preserve_negative_zero=True, reject_underflow=True, max_depth=64)
    if not _same(actual, expected):
        raise WireError(reason)


def check_omitted(row, reason):
    check_typed_column(row, "value_str", reason)
    name = row.get("field_name")
    if (name not in _OMITTED or not is_u32(row.get("handle"))
            or (row.get("group_path"), row["handle"]) != _OMITTED[name]
            or row.get("compatible_checksum") is not None
            or not valid_window(row.get("raw_bits"), row.get("bit_count"), 9) or row["raw_bits"] != bytes(2)):
        raise WireError(reason)
    if row.get("value_str") is not None:
        _compare(row["value_str"], dict(method=name, omitted=True, arguments={}), reason)


def check_word(row):
    """Check the unsigned companion separately from the historical signed analysis."""
    reason = "invalid reward child"
    check_typed_column(row, "value_i64", reason)
    if row.get("value_i64") is None:
        return
    if (row.get("group_path") != _INFO or not _WORD.fullmatch(row.get("field_name") or "")
            or not is_u32(row.get("handle")) or row["handle"] not in range(19, 28)
            or row.get("compatible_checksum") is not None
            or not valid_window(row.get("raw_bits"), row.get("bit_count"), 32)
            or row["value_i64"] != int.from_bytes(row["raw_bits"], "little")):
        raise WireError(reason)


def _member(name, leaf):
    raw, width = leaf.payload, leaf.width
    if name == "Rewards":
        return decode_exact(raw, width, "UInt32")
    if name in _ROUNDS or name == "TeamsOnMatchPoint":
        return decode_exact(raw, width, "Int32")
    if name == "InstancesOfReward":
        value = decode_exact(raw, width, "Int32")
        if value < 0:
            raise WireError("reward_count")
        return value
    if name == "RewardName":
        reader = ExactBits(raw, width)
        if reader.read(1):
            raise WireError("reward_name")
        text, number = reader.fstring(max_bytes=65536), reader.i32()
        reader.finish()
        if not text or number:
            raise WireError("reward_name")
        return dict(name=text, number=number)
    if name == "LocalizedRewardName":
        tree = decode_exact(raw, width, "FTextTree")
        if tree["history"] not in (3, 11):
            raise WireError("reward_text")
        return tree
    if name in ("RewardGrantStrategy", "Source"):
        bits = 2 if name == "RewardGrantStrategy" else 3
        if width != bits or raw[0] >= 1 << (bits - 1):
            raise WireError("reward_code")
        return raw[0]
    if name in ("TargetSlot", "AddedCompatibility"):
        return decode_exact(raw, width, "Byte")
    value = exact_ref(raw, width)
    if (name in ("MultiContents", "SlotModifiers") and (not value or value & 1)
            or name == "AuthPlayspaces" and not value & 1
            or name == "TeamPlayerStates" and value & 1):
        raise WireError("array_reference")
    return value


def _delta(row):
    field, root = row["field_name"], row["handle"]
    if not is_u32(root):
        raise WireError("array_declaration")
    if (field is None and row["group_path"] == "Drawbridge6" and root == 21
            and row.get("compatible_checksum") is None):
        field = "CharactersBeingPushed"
    else:
        groups, handles, checksum = _ARRAYS[field]
        if (row["group_path"] not in groups or root not in handles
                or row.get("compatible_checksum", checksum) != checksum):
            raise WireError("array_declaration")
    delta, extra = array_window(row["raw_bits"], row["bit_count"], canonical=True)
    # Both resize layouts end with a second packed zero. A clear does not.
    resize = delta.capacity > 0 and not delta.elements
    if extra != (resize and field in ("TrackedRewards", "CharactersBeingPushed")):
        raise WireError("array_trailer")
    if field == "TrackedRewards":
        if delta.capacity > 7 or (resize and delta.capacity != 1):
            raise WireError("reward_size")
        members = _REWARDS
    elif field == "RoundInfos":
        members = _ROUNDS
    elif field == _MATCH:
        # The row carries the method handle. The array starts at parameter 2.
        root, members = 2, ("TeamsOnMatchPoint",)
    elif field == "SlotModifiers":
        inline = root == 26 or any(item.handle == root + 2 for item in delta.leaves)
        members = ("TargetSlot", "AddedCompatibility") if inline else (field,)
        if delta.capacity != 2 or delta.elements != 2 or len(delta.leaves) != 2 * len(members):
            raise WireError("modifier_count")
    else:
        members = (field,)
    edits = []
    previous = (-1, -1)
    for item in delta.leaves:
        offset = item.handle - root - 1
        if item[:2] <= previous or not 0 <= offset < len(members):
            raise WireError("array_member")
        if item.index != previous[0]:
            edits.append(dict(index=item.index, members=[]))
        previous = item[:2]
        name = members[offset]
        edits[-1]["members"].append(dict(handle=item.handle, name=name, value=_member(name, item)))
    if len(edits) != delta.elements:
        raise WireError("empty_array_member")
    return dict(capacity=delta.capacity, edits=edits)


def check_array(row, reason):
    check_typed_column(row, "value_str", reason)
    if row.get("other_typed", False) is not False:
        raise WireError(reason)
    if row.get("value_str") is None:
        return
    try:
        _compare(row["value_str"], _delta(row), reason)
    except (ValueError, KeyError) as exc:
        raise WireError(reason) from exc


def _scalar(row, width, kind, column):
    reason = "companion_scalar"
    check_typed_column(row, column, reason)
    if not valid_window(row.get("raw_bits"), row.get("bit_count"), width):
        raise WireError(reason)
    ExactBits(row["raw_bits"], width).check_padding(reason)
    expected = decode_exact(row["raw_bits"], width, kind)
    if not _same(row.get(column), expected):
        raise WireError(reason)


def _drawbridge(row):
    h = row["handle"]
    if not is_u32(h):
        raise WireError("companion_bridge_handle")
    if h in (3, 12, 17, 18):
        _scalar(row, 2 if h == 18 else 3, "EnumByte", "value_i64")
    elif h in (16, 19, 20):
        _scalar(row, 32, "Float", "value_f64")
    elif h == 21:
        check_array(row, "companion_bridge_array")
    elif h == 24:
        _scalar(row, 1, "Bool", "value_bool")
    else:
        return False
    return True


def companions(batch, typed, *, checkpoint=False):
    """Select and verify table companions before restoring a wire-based view."""
    import pyarrow as pa
    import pyarrow.compute as pc

    names = [*_ARRAYS, *_OMITTED]
    if checkpoint:
        names.append("Type")

    def candidate(words):
        named = pc.is_in(words, value_set=pa.array(names, type=words.type))
        return pc.or_kleene(named, pc.starts_with(words, "TrackedRewards["))

    possible = text_predicate(batch["field_name"], candidate)
    bridge = text_predicate(batch["group_path"], pc.equal, "Drawbridge6")
    selected = pc.and_kleene(typed, pc.or_kleene(possible, bridge))
    indices = pc.indices_nonzero(selected)
    if not len(indices):
        return
    for i, row in zip(indices.to_pylist(), batch.take(indices).to_pylist(), strict=True):
        name, group = row["field_name"], row["group_path"]
        if name in _ARRAYS and group in _ARRAYS[name][0]:
            check_array(row, "companion_array")
        elif name in _OMITTED and group == _OMITTED[name][0]:
            check_omitted(row, "companion_omitted")
        elif group == _INFO and name.endswith("].Rewards"):
            check_word(row)
        elif name is None and group == "Drawbridge6" and row.get("compatible_checksum") is None:
            if not _drawbridge(row):
                continue
        elif (checkpoint and name == "Type" and group in GAME_STATES and row["handle"] in (91, 98, 110)
              and row["compatible_checksum"] == 2716306929):
            _scalar(row, 3, "EnumByte", "value_i64")
        else:
            continue
        yield i, row
