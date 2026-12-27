"""Reconcile observed ultimate counters without assigning a cost to a cast."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from export_scan import is_u32
from hold_interactions import ACTIVE, POINTS
from wire_bits import WireError

HELD, ACQUIRED = POINTS
TIME = itemgetter("time_ms")
ROW = itemgetter("physical_row_ordinal")
SERIES = itemgetter("actor_net_guid", "field_name")
WINDOW_MS = 50


def group_payloads(events, uses):
    """Annotate verified use rows that repeat the exact payload at the same clock.

    Repeated rows can have distinct event IDs and intervening records. Preserve
    every ordinal, including ties in which different pawns use an ultimate.
    """
    groups = defaultdict(list)
    previous = None
    for row in uses:
        if row.get("status", "decoded") != "decoded":
            continue
        if previous is not None and TIME(row) < previous:
            raise WireError("ultimate_event_order")
        previous = TIME(row)
        source = events[row["event_row_ordinal"]]
        groups[previous, bytes(source["raw_payload"])].append(row)
    for entries in groups.values():
        for index, row in enumerate(entries):
            row.update(first_payload_row_ordinal=entries[0]["event_row_ordinal"],
                       payload_index=index, payload_count=len(entries))


def _check_pair(rows, previous, held, acquired, origin):
    if any(r["status"] != "decoded" for r in rows):
        return "invalid_operand"
    if len({r["field_name"] for r in rows}) != len(rows):
        return "timestamp_collision"
    if len(rows) == 2:
        first, second = rows
        if (first["field_name"] != HELD or ROW(second) != ROW(first) + 1
                or any(not is_u32(first.get(key)) or not is_u32(second.get(key)) or first[key] != second[key]
                       for key in ("packet_id", "channel_index"))):
            return "nonadjacent_pair"
    if held is None or acquired is None or (origin and held != acquired):
        return "unseen_first_pair"
    if not 0 <= held <= 9 or acquired <= 0 or held > acquired:
        return "point_range"
    if previous and (TIME(rows[0]) <= previous["time_ms"] or rows[0]["packet_id"] < previous["last_packet_id"]
                     or ROW(rows[0]) <= previous["last_row_ordinal"]):
        return "counter_order"
    return "decoded"


def steps(writes, *, basis="conditional_zero"):
    """Compare complete pairs from an assumed zero or use the first observed pair as a baseline."""
    if basis not in ("conditional_zero", "first_write"):
        raise ValueError("unknown ultimate counter basis")
    groups = defaultdict(list)
    for row in writes:
        if row["field_name"] in POINTS:
            groups[row["actor_net_guid"], TIME(row)].append(row)
    last = {}
    for (actor, ms), rows in groups.items():
        prior = last.get(actor)
        previous = prior if prior and prior["status"] == "decoded" else None
        seen = {r["field_name"]: r for r in rows}
        held = seen[HELD]["value"] if HELD in seen else previous and previous["held"]
        acquired = seen[ACQUIRED]["value"] if ACQUIRED in seen else previous and previous["acquired"]
        origin = actor not in last and basis == "conditional_zero"
        status = _check_pair(rows, prior, held, acquired, origin)
        record = dict(actor_net_guid=actor, time_ms=ms, first_row_ordinal=ROW(rows[0]),
                      last_row_ordinal=ROW(rows[-1]), last_packet_id=rows[-1]["packet_id"], basis=basis,
                      channel_index=rows[0].get("channel_index"), first_packet_id=rows[0]["packet_id"],
                      held_present=HELD in seen, acquired_present=ACQUIRED in seen,
                      held=held, acquired=acquired, status=status,
                      previous_row_ordinal=previous and previous["last_row_ordinal"],
                      zero_origin=False, held_delta=None, grant=None, removed=None, half_grant=None)
        if status == "decoded" and (origin or previous):
            delta = held - (0 if origin else previous["held"])
            grant = acquired - (0 if origin else previous["acquired"])
            removed = grant - delta
            record.update(zero_origin=origin, held_delta=delta, grant=grant, removed=removed,
                          half_grant=removed > 0 and grant > 0 and grant == 2*held)
            if grant < 0 or removed < 0:
                record["status"] = "negative_residual"
        last[actor] = record
        yield record


def _last(series, ms):
    n = bisect_right(series, ms, key=TIME)
    return series[n-1] if n else None


def _within(series, start, end):
    return series[bisect_left(series, start, key=TIME):bisect_right(series, end, key=TIME)]


class History:
    def __init__(self, writes, balances):
        self.series, self.decreases = defaultdict(list), defaultdict(list)
        self.collisions, self.unordered = set(), set()
        for row in writes:
            key = SERIES(row)
            seq = self.series[key]
            if seq and TIME(row) == TIME(seq[-1]):
                self.collisions.add((key, TIME(row)))
            if seq and (TIME(row) < TIME(seq[-1]) or row["packet_id"] < seq[-1]["packet_id"]
                        or ROW(row) <= ROW(seq[-1])):
                self.unordered.add(key)
            seq.append(row)
        for step in balances:
            actor = step["actor_net_guid"]
            if (step["status"] == "decoded" and step["held_delta"] is not None and step["held_delta"] < 0
                    and not any((actor, name) in self.unordered for name in POINTS)):
                self.decreases[actor].append(step)

    def _usable(self, row):
        return (row is not None and row["status"] == "decoded" and SERIES(row) not in self.unordered
                and (SERIES(row), TIME(row)) not in self.collisions)

    def compare(self, saved):
        """Keep the frame cutoff primary. The one-millisecond lookahead is diagnostic."""
        key = SERIES(saved)
        series = self.series.get(key, ()) if key not in self.unordered else ()
        ms = TIME(saved)
        prior, through = _last(series, ms), _last(series, ms+1)
        def equal(row):
            return (self._usable(row) and row.get("object_net_guid") == saved.get("object_net_guid")
                    and row["value"] == saved["value"])

        exact, plus_one = equal(prior), equal(through)
        result = "cp_exact" if exact else "cp_next_one" if plus_one else "cp_gap"
        return {"result": result, "through_row_ordinal": prior and ROW(prior), "through_equal": exact,
                "next_one_row_ordinal": through and ROW(through), "next_one_equal": plus_one,
                "overshoot": exact and not plus_one}

    def corroborate(self, actor, ms, *, delay=WINDOW_MS):
        """A false write at the boundary supersedes a prior true flag."""
        key = actor, ACTIVE
        series = self.series.get(key, ()) if key not in self.unordered else ()
        before = _last(series, ms-1)
        through = _last(series, ms)
        active = through["value"] if self._usable(through) else None
        starts = [ROW(r) for r in _within(series, ms, ms+delay) if self._usable(r) and r["value"]]
        decreases = [r["first_row_ordinal"] for r in _within(self.decreases.get(actor, ()), ms, ms+WINDOW_MS)]
        return {"flag_window_ms": delay, "held_decrease_window_ms": WINDOW_MS,
                "prior_flag": before["value"] if self._usable(before) else None,
                "prior_flag_row_ordinal": before and ROW(before),
                "flag_at_start": active, "flag_at_start_row_ordinal": through and ROW(through),
                "true_row_ordinals": starts, "held_decrease_row_ordinals": decreases,
                "corroborated": active is True or bool(starts)}

    def spans(self, events):
        """Association includes the closing write. Active state ends immediately before it."""
        by_state = defaultdict(list)
        for event in events:
            if event["status"] == "decoded":
                by_state[event["player_state_net_guid"]].append(event)
        for series in by_state.values():
            series.sort(key=TIME)
        for (actor, name), series in self.series.items():
            if name != ACTIVE:
                continue
            start = None
            for write in [*series, None]:
                usable = self._usable(write)
                if usable and write["value"]:
                    if start is None:
                        start = write
                elif start is not None:
                    end = TIME(write) if usable else None
                    limit = end if usable else TIME(write)-1 if write else 0xFFFFFFFF
                    matched = _within(by_state.get(actor, ()), TIME(start)-WINDOW_MS, limit)
                    yield dict(actor_net_guid=actor, start_ms=TIME(start), start_row_ordinal=ROW(start),
                               end_ms=end, end_row_ordinal=ROW(write) if usable else None,
                               interrupted=write is not None and not usable,
                               association_lead_ms=WINDOW_MS, association_through_ms=limit if write else None,
                               active_event_row_ordinals=[e["event_row_ordinal"] for e in matched
                                                          if TIME(e) >= TIME(start) and TIME(e) != end],
                               event_row_ordinals=[e["event_row_ordinal"] for e in matched])
                    start = None


def claims(events):
    """Count additional claims on one decrease without assigning it to an event."""
    totals = Counter(i for e in events if e["status"] == "decoded"
                     for i in e["evidence"]["held_decrease_row_ordinals"])
    return sum(n-1 for n in totals.values())
