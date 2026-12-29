"""Project a scalar history without assigning order to conflicting writes in a packet."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from itertools import groupby, pairwise
from operator import itemgetter
from typing import NamedTuple

UNTYPED = object()
CLOCK = itemgetter(0, 1)


class Sample(NamedTuple):
    time: int
    packet: int
    ordinal: int
    value: object


def collapsed(samples, ambiguous, key, barriers=()):
    """A round reset compares before a tied write, an actor close compares after it."""
    history = []
    previous = object()
    epoch = 0
    for clock, writes in groupby(sorted(samples, key=itemgetter(0, 1, 2)), key=CLOCK):
        current = bisect_left(barriers, clock) if barriers else 0
        value = next(writes)[3]
        if any(write[3] is not value and write[3] != value for write in writes):
            history.append((*clock, None))
            ambiguous[key] += 1
            previous = object()
        elif value != previous or epoch != current:
            history.append((*clock, value))
            previous = value
        epoch = current
    return history


def value_at(history, clock):
    at = bisect_right(history, clock, key=CLOCK)
    return history[at - 1][2] if at else None


def changes(samples, ambiguous, key):
    for a, b in pairwise(collapsed(samples, ambiguous, key)):
        if a[2] is not None and b[2] is not None and b[2] != a[2]:
            yield a, b, b[2] - a[2]


def near(stamps, time, radius):
    return bisect_right(stamps, time + radius) - bisect_left(stamps, time - radius)


def switch_windows(switches, starts):
    for stamp in switches:
        next_start = bisect_right(starts, stamp)
        yield stamp, starts[next_start] if next_start < len(starts) else None


def switch_window(windows, time):
    return next(((a, b) for a, b in windows if a <= time and (b is None or time < b)), None)
