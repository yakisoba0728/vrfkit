"""Observe counters, prior-window barriers and clock comparisons without interpolation."""
from __future__ import annotations

import math
from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from ..wire import WireError
from .ability_resources import ACTIVE, AMOUNT, COOL, START
from .phase_samples import _sample

TIME, ORDER = itemgetter("time_ms"), itemgetter("physical_row_ordinal")
SLOT = itemgetter("object_net_guid", "group_path", "handle")
WIRE = itemgetter("bit_count", "raw_bits_hex")
MISMATCH = "resource_snapshot_bits"


def _previous(seq, limit, order):
    end = bisect_left(seq, limit, key=order)
    return seq[end - 1] if end else None


def _next(seq, row):
    i = bisect_right(seq, ORDER(row), key=ORDER)
    return seq[i] if i < len(seq) else None


class History:
    def __init__(self, records, actors):
        self.actors, self.rows = actors, []
        self.writes = defaultdict(lambda: defaultdict(list))
        self.rejected, self.amounts = defaultdict(list), defaultdict(list)
        for item in records:
            if item["checkpoint_index"] is not None:
                raise WireError("resource_order")
            if self.rows:
                prev = self.rows[-1]
                if (ORDER(prev) >= ORDER(item) or TIME(prev) > TIME(item) or prev["packet_id"] > item["packet_id"]):
                    raise WireError("resource_order")
            guid, key = item["actor_net_guid"], SLOT(item)
            good = item["status"] == "decoded"
            previous = self.prior(item, key[2]) if good else None
            before = previous and previous["value"]
            amount = item["value"]
            difference = amount - before if type(before) is int and type(amount) is int else None
            row = dict(item, previous_value=before, previous_row_ordinal=previous and ORDER(previous), difference=difference)
            self.rows.append(row)
            if good:
                self.writes[guid][key].append(row)
                if item["field_name"] == AMOUNT:
                    self.amounts[guid, TIME(row)].append(row)
            else:
                # Either half of the identity can be damaged. Both histories lose continuity.
                self.rejected["actor", guid].append(row)
                self.rejected["object", key[0]].append(row)

    def barriers(self, guid, obj):
        return self.rejected.get(("actor", guid), ()), self.rejected.get(("object", obj), ())

    def _last(self, guid, key, limit, order):
        seq = self.writes.get(guid, {}).get(key, ())
        last = _previous(seq, limit, order)
        if last:
            for errors in self.barriers(guid, key[0]):
                bad = _previous(errors, limit, order)
                if bad and ORDER(bad) > ORDER(last):
                    return None
        return last

    def prior(self, row, handle):
        key = row["object_net_guid"], row["group_path"], handle
        return self._last(row["actor_net_guid"], key, ORDER(row), ORDER)

    def at(self, guid, ms, obj=None):
        return [dict(row_ordinal=ORDER(r), value=r["value"], object_net_guid=r["object_net_guid"], difference=r["difference"])
                for r in self.amounts.get((guid, ms), ()) if obj is None or obj == r["object_net_guid"]]

    def _comparison(self, scope, actors, row, duplicate):
        if row["status"] != "decoded":
            return row["status"], None
        guid, ms, key = row["actor_net_guid"], TIME(row), SLOT(row)
        opening, close = actors.opens.get(guid), self.actors.closes.get(guid)
        before = self._last(guid, key, ms, TIME)
        through = self._last(guid, key, ms + 1, TIME)
        if (row["checkpoint_index"] != scope or not opening or guid in self.actors.conflicts or guid in actors.conflicts
                or TIME(opening) != ms or opening["class_path"] != row["class_path"] or close and TIME(close) < ms
                or through and any(through[k] != row[k] for k in ("class_path", "component_path"))):
            return "resource_snapshot_actor", None
        if duplicate:
            return "resource_snapshot_duplicate", None
        series = self.writes.get(guid, {}).get(key, ())
        count = bisect_right(series, ms, key=TIME) - bisect_left(series, ms, key=TIME)
        link = dict(prior_row_ordinal=before and ORDER(before), prior_equal=before and WIRE(before) == WIRE(row),
                    through_row_ordinal=through and ORDER(through), through_equal=through and WIRE(through) == WIRE(row),
                    rows_at_time=count)
        if not through:
            return "resource_snapshot_extra", link
        return ("decoded" if link["through_equal"] else MISMATCH), link

    def compare(self, scope, actors, rows):
        saved, missing = [], []
        seen = Counter((r["actor_net_guid"], SLOT(r)) for r in rows)
        for row in rows:
            identity = row["actor_net_guid"], SLOT(row)
            status, link = self._comparison(scope, actors, row, seen[identity] > 1)
            saved.append(dict(row, main=link, status=status))
        for guid, opened in actors.opens.items():
            for key in self.writes.get(guid, {}):
                if (guid, key) not in seen:
                    last = self._last(guid, key, TIME(opened) + 1, TIME)
                    if last:
                        missing.append(dict(checkpoint_index=scope, checkpoint_actor_ordinal=ORDER(opened),
                                            actor_net_guid=guid, object_net_guid=key[0], group_path=key[1], handle=key[2],
                                            time_ms=TIME(opened), through_row_ordinal=ORDER(last),
                                            status="resource_snapshot_missing"))
        return saved, missing


def _sampled(row):
    return dict(row_ordinal=ORDER(row), value=row["value"]) if row else None


def _finite(n):
    if not math.isfinite(n):
        raise WireError("resource_time_overflow")
    return n


def _duration(row, ms):
    if row:
        error = _finite(ms - 1000 * row["value"]) if ms is not None else None
        return dict(_sampled(row), difference_ms=error)
    return None


def cooldowns(history, world):
    boundaries, flags, starts = defaultdict(list), defaultdict(list), []
    for r in history.rows:
        if r["status"] != "decoded" or r["group_path"] != COOL:
            continue
        key = r["actor_net_guid"], r["object_net_guid"]
        if r["field_name"] == ACTIVE:
            flags[key, TIME(r)].append(_sampled(r))
            if r["value"] is False:
                boundaries[key].append(r)
        elif r["field_name"] == START:
            starts.append(r)
            boundaries[key].append(r)
    for start in starts:
        actor, obj, ms, stamp = start["actor_net_guid"], start["object_net_guid"], TIME(start), start["value"]
        key = actor, obj
        end = _next(boundaries[key], start)
        barriers = (_next(seq, start) for seq in history.barriers(*key))
        failure = min((item for item in barriers if item), key=ORDER, default=None)
        rejected, reason = None, "unclosed"
        if failure and (not end or ORDER(failure) < ORDER(end)):
            end, rejected, reason = None, ORDER(failure), "interrupted"
        elif end:
            reason = "inactive" if end["field_name"] == ACTIVE else "rewrite"
        elapsed = TIME(end) - ms if end else None
        clock = _sample(world, ms, stamp)
        if clock["difference"] is not None:
            _finite(clock["difference"])
        yield dict(actor_net_guid=actor, object_net_guid=obj, time_ms=ms, timestamp=stamp, stamp_row_ordinal=ORDER(start),
                   world=clock, flags_at_start=flags[key, ms], active_before=_sampled(history.prior(start, 4)),
                   pause_before=_sampled(history.prior(start, 5)), duration=_duration(history.prior(start, 2), elapsed),
                   deprecated_duration=_duration(history.prior(start, 7), elapsed), start_amounts=history.at(actor, ms),
                   end_row_ordinal=end and ORDER(end), end_ms=end and TIME(end), elapsed_ms=elapsed, reason=reason,
                   rejected_row_ordinal=rejected, timestamp_gap=_finite(end["value"] - stamp) if reason == "rewrite" else None,
                   end_amounts=history.at(actor, TIME(end)) if end else None,
                   shifted_amounts=history.at(actor, TIME(end) + 2000) if end else None)
