"""Compare life-number hypotheses independently on an exact character NetGUID."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
from operator import itemgetter

from wire_bits import WireError

TIME = itemgetter("time_ms")
PACKET = itemgetter("packet_id")
FIRST = itemgetter("first_row_ordinal")
LAST = itemgetter("last_row_ordinal")
ROW = itemgetter("physical_row_ordinal")


def _add(seq, item, first, last):
    if seq and (last(seq[-1]) >= first(item) or TIME(seq[-1]) > TIME(item) or PACKET(seq[-1]) > PACKET(item)):
        raise WireError("life_order")
    seq.append(item)


def _locate(seq, i, t, p, first, last):
    pos = bisect_left(seq, i, key=first)
    if pos:
        prev = seq[pos-1]
        if last(prev) >= i or TIME(prev) > t or PACKET(prev) > p:
            raise WireError("life_prior_order")
    return pos


def _evidence(value, count, preceding, write):
    inv = write and write["value"]
    return dict(reset_count=count, preceding_reset=preceding,
                inventory_value=inv, inventory_row=ROW(write) if write else None,
                reset_agrees=count == value if count is not None and value is not None else None,
                inventory_agrees=inv == value if inv is not None and value is not None else None)


class Index:
    """A reset advances only its own body. Never carry a count across a reconnect.

    A rejected reset might have addressed any character. Keep the reliable
    prefix, then suppress all subsequent counts. The inventory comparison
    is independent and can be missing even when the count is exact.
    """

    def __init__(self, resets, writes, *, invalid_from=None):
        self.resets = defaultdict(list)
        self.writes = defaultdict(list)
        self.invalid_from = invalid_from
        for call in resets:
            actor = call["target"]["character_net_guid"]
            _add(self.resets[actor], call, FIRST, LAST)
        for row in writes:
            _add(self.writes[row["actor_net_guid"]], row, ROW, ROW)

    def compare(self, actor, i, t, p, value):
        resets, writes = self.resets.get(actor, ()), self.writes.get(actor, ())
        count = _locate(resets, i, t, p, FIRST, LAST)
        j = _locate(writes, i, t, p, ROW, ROW)
        if self.invalid_from is not None and i >= self.invalid_from:
            count = None
        return _evidence(value, count, FIRST(resets[count-1]) if count else None, writes[j-1] if j else None)

    def snapshot(self, actor, inventory, t, value):
        """Compare strictly earlier main evidence. Packet IDs belong to separate streams."""
        if self.invalid_from is not None:
            return None
        resets, writes = self.resets.get(actor, ()), self.writes.get(actor, ())
        n, j = bisect_left(resets, t, key=TIME), bisect_left(writes, t, key=TIME)
        if (not j or (n < len(resets) and TIME(resets[n]) == t) or (j < len(writes) and TIME(writes[j]) == t)
                or writes[j-1]["object_net_guid"] != inventory or writes[j-1]["value"] is None):
            return None
        return _evidence(value, n, FIRST(resets[n-1]) if n else None, writes[j-1])
