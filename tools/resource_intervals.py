"""Intervals anchored only by transmitted cooldown timestamps.

A second timestamp can arrive while the last active flag is still true.
Stop at the first subsequent timestamp or false flag. Preserve the prior
flag separately from any flag written at the starting millisecond.
"""
from __future__ import annotations

from bisect import bisect_right
from collections import defaultdict
import math

from ability_resources import ACTIVE, AMOUNT, COOL, START
from phase_samples import _compare
from resource_history import ORDER, TIME
from wire_bits import WireError


def _sample(row):
    return dict(row_ordinal=ORDER(row), value=row["value"]) if row else None


class Amounts:
    def __init__(self, history):
        self.writes = defaultdict(list)
        for row in history.rows:
            if row["status"] == "decoded" and row["field_name"] == AMOUNT:
                self.writes[row["actor_net_guid"], TIME(row)].append(row)

    def at(self, actor, ms, component=None):
        return [dict(_sample(r), object_net_guid=r["object_net_guid"], difference=r["difference"])
                for r in self.writes.get((actor, ms), ())
                if component is None or r["object_net_guid"] == component]


def _finite(value):
    if not math.isfinite(value):
        raise WireError("resource_time_overflow")
    return value


def _duration(row, elapsed):
    if not row:
        return None
    delta = None if elapsed is None else _finite(elapsed - 1000 * row["value"])
    return dict(_sample(row), difference_ms=delta)


def _next(series, start):
    i = bisect_right(series, ORDER(start), key=ORDER)
    return series[i] if i < len(series) else None


def cooldowns(history, amounts, world):
    starts, boundaries, flags = [], defaultdict(list), defaultdict(list)
    for row in history.rows:
        if row["status"] != "decoded" or row["group_path"] != COOL:
            continue
        key = row["actor_net_guid"], row["object_net_guid"]
        if row["field_name"] == ACTIVE:
            flags[key, TIME(row)].append(_sample(row))
            if row["value"] is False:
                boundaries[key].append(row)
        if row["field_name"] == START:
            starts.append(row)
            boundaries[key].append(row)

    for start in starts:
        a, obj = key = start["actor_net_guid"], start["object_net_guid"]
        t, stamp = TIME(start), start["value"]
        end = _next(boundaries[key], start)
        errors = (_next(series, start) for series in history.barriers(a, obj))
        error = min((r for r in errors if r), key=ORDER, default=None)
        rejected = None
        if error and (not end or ORDER(error) < ORDER(end)):
            reason, rejected, end = "interrupted", ORDER(error), None
        elif end:
            reason = "rewrite" if end["field_name"] == START else "inactive"
        else:
            reason = "unclosed"
        elapsed = TIME(end) - t if end else None
        gap = _finite(end["value"] - stamp) if reason == "rewrite" else None
        clock = _compare(world, t, stamp)
        if clock["difference"] is not None:
            _finite(clock["difference"])
        yield dict(actor_net_guid=a, object_net_guid=obj, time_ms=t, stamp_row_ordinal=ORDER(start),
                   timestamp=stamp, world=clock, active_before=_sample(history.prior(start, 4)),
                   flags_at_start=flags[key, t], pause_before=_sample(history.prior(start, 5)),
                   duration=_duration(history.prior(start, 2), elapsed),
                   deprecated_duration=_duration(history.prior(start, 7), elapsed),
                   start_amounts=amounts.at(a, t), reason=reason, rejected_row_ordinal=rejected,
                   end_row_ordinal=end and ORDER(end), end_ms=end and TIME(end), elapsed_ms=elapsed,
                   timestamp_gap=gap, end_amounts=amounts.at(a, TIME(end)) if end else None,
                   shifted_amounts=amounts.at(a, TIME(end)+2000) if end else None)
