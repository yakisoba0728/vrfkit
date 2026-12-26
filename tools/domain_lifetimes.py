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
