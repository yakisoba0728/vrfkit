"""One rule for telling an actor's wake-up from a second open.

Dormancy releases an actor's channel but does not end the actor. The export
writes another `open` row when it wakes, possibly on a new channel, and that
row continues the lifetime. An `open` with no `dormant` row since the last
one is still a conflicting reopen (docs/GAMEPLAY_API.md).
"""
from __future__ import annotations


class Dormancy:
    """Follow the lifecycle rows in physical order. `wakes` counts continued lifetimes."""

    def __init__(self):
        self._open, self._asleep = set(), set()
        self.wakes = 0

    def continues(self, actor, event):
        """Whether this row is a wake-up `open`, which starts no new lifetime.

        `actor` is any hashable key, such as a GUID with its checkpoint index.
        """
        if event == "open":
            woke = actor in self._asleep
            self._asleep.discard(actor)
            self._open.add(actor)
            self.wakes += woke
            return woke
        if event == "dormant":
            # Without an open row there is no lifetime to continue.
            if actor in self._open:
                self._asleep.add(actor)
        elif event == "close":
            self._open.discard(actor)
            self._asleep.discard(actor)
        return False


def channel_opening(entries, row, *, allow_close=False, allow_open_packet=False):
    """Return the channel's physical open for one unambiguous actor lifetime.

    RPC evidence requires a channel as well as an actor. Preserve the
    opening-packet and close rules of the caller, including across a wake.
    """
    opening = active = last = None
    asleep = closed = False
    for ordinal, event in entries:
        time, packet = event["time_ms"], event["packet_id"]
        if closed or last and (time < last[0] or packet < last[1]):
            return None
        last = time, packet
        if event["event"] == "open":
            if opening and (not asleep or opening.get("class_path") != event.get("class_path")):
                return None
            opening, asleep = event, False
            if time <= row["time_ms"] and packet <= row["packet_id"]:
                active = (ordinal, event)
        elif not opening or event["channel_index"] != opening["channel_index"]:
            return None
        elif event["event"] == "dormant":
            asleep = True
            if packet < row["packet_id"] or time < row["time_ms"]:
                active = None
        elif event["event"] == "close" and allow_close:
            if packet < row["packet_id"] or time < row["time_ms"]:
                return None
            closed = True
        else:
            return None
    if not active or active[1]["channel_index"] != row["channel_index"]:
        return None
    if not allow_open_packet and active[1]["packet_id"] == row["packet_id"]:
        return None
    return active
