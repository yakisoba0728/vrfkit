"""Independent owner and slot witnesses for connection votes at any time."""
from __future__ import annotations

from bisect import bisect_right
from operator import itemgetter

from wire_bits import WireError

_MAX_GUID = 0xFFFFFFFF


def _time(value):
    if type(value) is not int or value < 0:
        raise WireError("votes_time")


def _ordinal(value):
    if type(value) is not int or value < 0:
        raise WireError("votes_ordinal")


def _positive_even(value, code):
    if type(value) is not int or not 0 < value <= _MAX_GUID or value & 1:
        raise WireError(code)


def _controller(value):
    if type(value) is not int or not 0 <= value <= _MAX_GUID or value & 1:
        raise WireError("votes_controller")


def _slots(slots):
    if not isinstance(slots, (tuple, list)) or not 1 <= len(slots) <= 6:
        raise WireError("votes_slots")
    result, seen = [], set()
    for slot in slots:
        if not isinstance(slot, (tuple, list)) or len(slot) != 3:
            raise WireError("votes_slot")
        player, afk, status = slot
        _positive_even(player, "votes_subject")
        if type(afk) is not bool:
            raise WireError("votes_afk")
        if type(status) is not int or not 1 <= status <= 4:
            raise WireError("votes_status")
        if player in seen:
            raise WireError("votes_duplicate")
        seen.add(player)
        result.append((player, afk, status))
    return tuple(result)


class Timeline:
    """Ordered Owner and array writes; queries never expose internal rows."""

    __slots__ = ("_ordinal", "_times", "_last_time", "_owners", "_arrays")

    def __init__(self):
        self._ordinal = -1
        self._times = set()
        self._last_time = {}
        self._owners = {}
        self._arrays = {}

    def _accept(self, time_ms, ordinal, actor):
        _time(time_ms)
        _ordinal(ordinal)
        _positive_even(actor, "votes_actor")
        if ordinal <= self._ordinal:
            raise WireError("votes_order")
        last = self._last_time.get(actor)
        if last is not None and time_ms < last:
            raise WireError("votes_actor_time")

    def owner(self, time_ms, ordinal, actor, controller):
        self._accept(time_ms, ordinal, actor)
        _controller(controller)
        self._ordinal = ordinal
        self._last_time[actor] = time_ms
        self._times.add(time_ms)
        self._owners.setdefault(actor, []).append((time_ms, ordinal, controller))

    def array(self, time_ms, ordinal, actor, slots):
        self._accept(time_ms, ordinal, actor)
        folded = _slots(slots)
        self._ordinal = ordinal
        self._last_time[actor] = time_ms
        self._times.add(time_ms)
        self._arrays.setdefault(actor, []).append((time_ms, ordinal, folded))

    def times(self):
        return tuple(sorted(self._times))

    def at(self, time_ms):
        if type(time_ms) is not int:
            raise WireError("votes_time")
        if time_ms < 0:
            return {}
        found = {}
        for actor, owners in self._owners.items():
            arrays = self._arrays.get(actor)
            if not arrays:
                continue
            oi = bisect_right(owners, time_ms, key=itemgetter(0)) - 1
            if oi < 0:
                continue
            owner_time, owner_ordinal, controller = owners[oi]
            if controller == 0:
                continue
            ai = bisect_right(arrays, time_ms, key=itemgetter(0)) - 1
            if ai < 0:
                continue
            array_time, array_ordinal, slots = arrays[ai]
            for index, (player, afk, status) in enumerate(slots):
                found.setdefault(player, []).append({
                    "actor_net_guid": actor,
                    "controller_net_guid": controller,
                    "owner_row_ordinal": owner_ordinal,
                    "owner_time_ms": owner_time,
                    "array_row_ordinal": array_ordinal,
                    "array_time_ms": array_time,
                    "index": index,
                    "afk": afk,
                    "status": status,
                })
        return {
            player: tuple(sorted(votes, key=itemgetter("actor_net_guid")))
            for player, votes in sorted(found.items())
        }
