"""Group consecutive trailer tag-4 item calls per mapped character body.

A run is a maximal sequence of same-body, same-item tag-4 calls with trailer
byte 1. The observations keep that byte separate from its possible meanings.
The original action dictionaries are yielded by reference.
"""
from __future__ import annotations

from extract_input_actions import CONTROLLER, COORDINATES
from wire_bits import WireError

TAGS = frozenset((0, 1, 3, 4, 8, 10))


def _integer(value):
    return type(value) is int


def _guid(value):
    return _integer(value) and value > 0 and value % 2 == 0


def _coordinates(record):
    identity = record.get("identity")
    if not isinstance(identity, dict) or any(key not in identity for key in COORDINATES):
        raise WireError("coordinates")
    for key in ("time_ms", "packet_id", "channel_index", "actor_net_guid"):
        if not _integer(identity[key]) or identity[key] < 0:
            raise WireError("coordinates")
    if not _guid(identity["actor_net_guid"]) or identity["object_net_guid"] is not None:
        raise WireError("coordinates")
    if identity["group_path"] != CONTROLLER:
        raise WireError("coordinates")
    return identity


def _association(record):
    association = record.get("association")
    if not isinstance(association, dict) or association.get("status") != "mapped":
        raise WireError("association")
    state = association.get("state_net_guid")
    body = association.get("character_net_guid")
    if not _guid(state):
        raise WireError("state_id")
    if not _guid(body):
        raise WireError("body_id")
    return state, body


def _event(record):
    event = record.get("input")
    if not isinstance(event, dict):
        raise WireError("input")
    tag = event.get("tag")
    if not _integer(tag) or tag not in TAGS:
        raise WireError("tag")
    if tag != 4:
        return tag, False, None
    trailer = event.get("trailer")
    if type(trailer) is not bool:
        raise WireError("trailer")
    item = event.get("item_net_guid")
    if not _integer(item) or item % 2 or (item and not 128 <= item < 1 << 21):
        raise WireError("item_reference")
    return tag, trailer, item


def _ordinal(window):
    if not isinstance(window, dict):
        raise WireError("parameters")
    value = window.get("physical_row_ordinal")
    if not _integer(value) or value < 0:
        raise WireError("parameters")
    return value


def runs(records, *, observe=None):
    """Yield each run and its next same-body call, or None at EOF.

    An optional observer sees every validated input in physical order,
    including calls which belong to no run.
    """
    pending = {}
    bodies = {}
    last_data = None
    for record in records:
        if not isinstance(record, dict):
            raise WireError("record")
        if record.get("status") != "decoded":
            raise WireError("status")
        state, body = _association(record)
        identity = _coordinates(record)
        player_id = record.get("player_id")
        if not _integer(player_id):
            raise WireError("player_id")
        player = _ordinal(record.get("player_parameter"))
        data = _ordinal(record.get("data_parameter"))
        if data != player + 1:
            raise WireError("parameter_adjacency")
        if last_data is not None and (data <= last_data or player <= last_data):
            raise WireError("ordinal_order")
        last_data = data
        key = (state, player_id, identity["actor_net_guid"], identity["channel_index"])
        previous = bodies.get(body)
        if previous is not None and (previous[0] != key or identity["time_ms"] < previous[1]
                                     or identity["packet_id"] < previous[2]):
            raise WireError("body_identity")
        bodies[body] = (key, identity["time_ms"], identity["packet_id"])
        tag, trailer, item = _event(record)
        if observe is not None:
            observe(record)
        current = pending.get(body)
        if tag == 4 and trailer:
            if current is not None and current["item"] == item:
                current["calls"].append(record)
                continue
            if current is not None:
                del pending[body]
                yield {"calls": current["calls"], "following": record}
            pending[body] = {"item": item, "calls": [record], "first": data}
        elif current is not None:
            del pending[body]
            yield {"calls": current["calls"], "following": record}
    for body in sorted(pending, key=lambda value: pending[value]["first"]):
        yield {"calls": pending[body]["calls"], "following": None}
