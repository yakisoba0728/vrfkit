"""Compare resource writes in physical order, then check each saved population.

A checkpoint can contain the last write at its own millisecond. Keep the
strictly earlier comparison too. Neither comparison seeds the main history.
"""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from wire_bits import WireError

ORDER = itemgetter("physical_row_ordinal")
TIME = itemgetter("time_ms")
SLOT = itemgetter("object_net_guid", "group_path", "handle")


def precedes(earlier, later):
    """Physical fields must advance and neither replay clock may go backwards."""
    return (ORDER(earlier) < ORDER(later) and TIME(earlier) <= TIME(later)
            and earlier["packet_id"] <= later["packet_id"])


def _equal(row, other):
    if other is None:
        return None
    return (row["bit_count"], row["raw_bits_hex"]) == (other["bit_count"], other["raw_bits_hex"])


class History:
    def __init__(self, records, actors):
        self.actors = actors
        self.rows = []
        self.writes = defaultdict(lambda: defaultdict(list))
        self.rejected = defaultdict(list)
        for row in records:
            if row["checkpoint_index"] is not None or self.rows and not precedes(self.rows[-1], row):
                raise WireError("resource_order")
            a, key = row["actor_net_guid"], SLOT(row)
            prior = None
            if row["status"] == "decoded":
                series = self.writes[a][key]
                prior = self._last(series, a, key[0], ORDER(row), ORDER)
            else:
                # The corrupt member may be a handle, a group, an object
                # or the actor itself. Invalidate both possible histories.
                self.rejected["actor", a].append(row)
                self.rejected["object", key[0]].append(row)
            before = prior and prior["value"]
            change = row["value"] - before if type(before) is int and type(row["value"]) is int else None
            current = dict(row, previous_row_ordinal=prior and ORDER(prior), previous_value=before, difference=change)
            self.rows.append(current)
            if row["status"] == "decoded":
                series.append(current)

    def barriers(self, actor, obj):
        return (self.rejected.get(("actor", actor), ()), self.rejected.get(("object", obj), ()))

    def _last(self, series, actor, obj, limit, order):
        i = bisect_left(series, limit, key=order)
        if not i:
            return None
        last = series[i-1]
        for errors in self.barriers(actor, obj):
            j = bisect_left(errors, limit, key=order)
            if j and ORDER(errors[j-1]) > ORDER(last):
                return None
        return last

    def prior(self, row, handle):
        a, obj = row["actor_net_guid"], row["object_net_guid"]
        key = obj, row["group_path"], handle
        return self._last(self.writes.get(a, {}).get(key, ()), a, obj, ORDER(row), ORDER)

    def _comparison(self, scope, actors, row, duplicate):
        if row["status"] != "decoded":
            return row["status"], None
        a, ms, key = row["actor_net_guid"], TIME(row), SLOT(row)
        series = self.writes.get(a, {}).get(key, ())
        before = self._last(series, a, key[0], ms, TIME)
        through = self._last(series, a, key[0], ms+1, TIME)
        opening = actors.opens.get(a)
        end = self.actors.closes.get(a)
        # Packet IDs and channel indices apply inside one population only.
        if (scope != row["checkpoint_index"] or not opening or a in actors.conflicts or a in self.actors.conflicts
                or TIME(opening) != ms or opening["class_path"] != row["class_path"] or end and TIME(end) < ms
                or through and (through["class_path"] != row["class_path"]
                                or through["component_path"] != row["component_path"])):
            return "resource_snapshot_actor", None
        if duplicate:
            return "resource_snapshot_duplicate", None
        same = bisect_right(series, ms, key=TIME) - bisect_left(series, ms, key=TIME)
        result = dict(prior_row_ordinal=before and ORDER(before), prior_equal=_equal(row, before),
                      through_row_ordinal=through and ORDER(through), through_equal=_equal(row, through),
                      rows_at_time=same)
        if not through:
            return "resource_snapshot_extra", result
        return ("decoded" if result["through_equal"] else "resource_snapshot_bits"), result

    def compare(self, scope, actors, saved):
        """Report every snapshot window and any absent handle of a present actor."""
        saved = list(saved)
        seen = Counter((r["actor_net_guid"], SLOT(r)) for r in saved)
        rows, gaps = [], []
        for row in saved:
            duplicate = seen[row["actor_net_guid"], SLOT(row)] > 1
            status, main = self._comparison(scope, actors, row, duplicate)
            rows.append(dict(row, status=status, main=main))
        for a, opening in actors.opens.items():
            ms = TIME(opening)
            for key, series in self.writes.get(a, {}).items():
                if (a, key) in seen:
                    continue
                last = self._last(series, a, key[0], ms+1, TIME)
                if last:
                    gaps.append(dict(checkpoint_index=scope, checkpoint_actor_ordinal=ORDER(opening), time_ms=ms,
                                     actor_net_guid=a, object_net_guid=key[0], group_path=key[1], handle=key[2],
                                     through_row_ordinal=ORDER(last), status="resource_snapshot_missing"))
        return rows, gaps
