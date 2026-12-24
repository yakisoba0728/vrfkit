"""Independent verification of AllPlayersObfuscatedPlayerInformation child rows."""
from __future__ import annotations

import check_unique_ids
from wire_bits import InputError, WireError, parse_array

GROUP = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
FIELD = "AllPlayersObfuscatedPlayerInformation"
PARENT_HANDLE = 47
PARENT_CHECKSUM = 1349268968
OTHER_HANDLES = frozenset({26, 29, 50})
HANDLES = frozenset({PARENT_HANDLE, *OTHER_HANDLES})
MEMBERS = {48: "SubjectUniqueId", 49: "bIsAfk", 50: "ConnectionStatus"}
WIDTHS = {48: 408, 49: 1, 50: 3}
TYPED = ("value_i64", "value_f64", "value_bool", "value_str")
PROJECTION = {48: "value_str", 49: "value_bool", 50: "value_i64"}
SCOPE = ("actor_net_guid", "object_net_guid", "channel_index", "group_path", "packet_id", "time_ms")
CHECKPOINT = ("checkpoint_index", "checkpoint_id")
REQUIRED_PARENT = (
    *SCOPE, "handle", "field_name", "compatible_checksum", "bit_count", "raw_bits",
)
REQUIRED_CHILD = REQUIRED_PARENT


def _same(left, right):
    return type(left) is type(right) and left == right


def _parent(parent):
    if not isinstance(parent, dict) or any(key not in parent for key in REQUIRED_PARENT):
        raise WireError("parent")
    if type(parent["group_path"]) is not str or type(parent["field_name"]) is not str:
        raise WireError("parent")
    if type(parent["handle"]) is not int or parent["handle"] not in HANDLES:
        raise WireError("parent_handle")
    if type(parent["compatible_checksum"]) is not int:
        raise WireError("parent_checksum")
    if type(parent["raw_bits"]) is not bytes or type(parent["bit_count"]) is not int:
        raise WireError("parent")
    if parent["bit_count"] < 0:
        raise WireError("parent")
    for key in ("actor_net_guid", "channel_index", "packet_id", "time_ms"):
        if type(parent[key]) is not int:
            raise WireError("parent")
    if parent["object_net_guid"] is not None:
        raise WireError("parent")
    if any(parent.get(name) is not None for name in TYPED):
        raise WireError("parent_columns")
    for key in CHECKPOINT:
        if key in parent and parent[key] is not None:
            expected = int if key == "checkpoint_index" else str
            if type(parent[key]) is not expected:
                raise WireError("parent")
    if parent["field_name"] != FIELD:
        raise WireError("parent_scope")
    if parent["handle"] == PARENT_HANDLE:
        if parent["group_path"] != GROUP:
            raise WireError("parent_scope")
        if parent["compatible_checksum"] != PARENT_CHECKSUM:
            raise WireError("parent_checksum")


def _children(ordinal, children):
    if not isinstance(children, (list, tuple)):
        raise WireError("children")
    if type(ordinal) is not int or ordinal < 0:
        raise WireError("ordinal")
    start = ordinal - len(children)
    if start < 0:
        raise WireError("child_order")
    pairs = []
    for position, pair in enumerate(children):
        if not isinstance(pair, (tuple, list)) or len(pair) != 2:
            raise WireError("child")
        index, child = pair
        if type(index) is not int or index < 0:
            raise WireError("child_index")
        if index != start + position:
            raise WireError("child_order")
        if not isinstance(child, dict):
            raise WireError("child")
        pairs.append((index, child))
    return pairs


def _scope(parent, child):
    if any(key not in child for key in REQUIRED_CHILD):
        raise WireError("child_shape")
    for key in SCOPE:
        if not _same(parent[key], child[key]):
            raise WireError("child_scope")
    if child["object_net_guid"] is not None:
        raise WireError("child_scope")
    for key in CHECKPOINT:
        if (key in parent) != (key in child):
            raise WireError("child_scope")
        if key in parent and not _same(parent[key], child[key]):
            raise WireError("child_scope")


def _projection(handle, child, payload, width):
    allowed = PROJECTION[handle]
    for name in TYPED:
        if name != allowed and child.get(name) is not None:
            raise WireError("child_projection")
    value = child.get(allowed)
    if handle == 48:
        if value is not None and type(value) is not str:
            raise WireError("child_projection")
        try:
            check_unique_ids.decode_checked(payload, width, value)
        except WireError as error:
            raise WireError("child_projection") from error
    elif handle == 49:
        if value is not None and (type(value) is not bool or value != bool(payload[0])):
            raise WireError("child_projection")
    else:
        if value is not None and (type(value) is not int or value != payload[0]):
            raise WireError("child_projection")


def verify(ordinal, parent, children):
    """Return the number of verified child rows immediately before `parent`."""
    _parent(parent)
    pairs = _children(ordinal, children)
    if parent["handle"] != PARENT_HANDLE:
        if pairs:
            raise WireError("unexpected_children")
        return 0
    if not pairs:
        raise WireError("child_count")
    try:
        _, _, leaves = parse_array(
            parent["raw_bits"], parent["bit_count"], set(MEMBERS), canonical=True)
    except InputError as error:
        raise WireError("parent_window") from error
    if len(leaves) != len(pairs):
        raise WireError("child_count")
    for (_, child), (index, handle, width, payload) in zip(pairs, leaves, strict=True):
        if handle not in WIDTHS or width != WIDTHS[handle]:
            raise WireError("child_width")
        _scope(parent, child)
        name = f"{FIELD}[{index}].{MEMBERS[handle]}"
        if type(child["field_name"]) is not str or child["field_name"] != name:
            raise WireError("child_name")
        if type(child["handle"]) is not int or child["handle"] != handle:
            raise WireError("child_handle")
        if child["compatible_checksum"] is not None:
            raise WireError("child_checksum")
        if type(child["bit_count"]) is not int or child["bit_count"] != width:
            raise WireError("child_width")
        if type(child["raw_bits"]) is not bytes or child["raw_bits"] != payload:
            raise WireError("child_payload")
        _projection(handle, child, payload, width)
    return len(pairs)
