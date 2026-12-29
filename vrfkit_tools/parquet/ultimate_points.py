"""Account for points as observed. A residual is never a price attributed to a use."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from collections.abc import Iterable, Iterator
from itertools import chain
from operator import itemgetter

from ..wire import WireError, is_u32
from .hold_interactions import ACTIVE, POINTS

HELD, ACQUIRED = POINTS
ROW = itemgetter("physical_row_ordinal")
TIME = itemgetter("time_ms")
SERIES = itemgetter("actor_net_guid", "field_name")
WINDOW_MS = 50


def group_payloads(events: list[dict], uses: Iterable[dict]) -> None:
    buckets = defaultdict(list)
    previous = -1
    for use in uses:
        if use.get("status", "decoded") == "decoded":
            stamp = TIME(use)
            if stamp < previous:
                raise WireError("ultimate_event_order")
            previous = stamp
            payload = events[use["event_row_ordinal"]]["raw_payload"]
            buckets[stamp, bytes(payload)].append(use)
    for matches in buckets.values():
        first = matches[0]["event_row_ordinal"]
        for index, event in enumerate(matches):
            event.update(first_payload_row_ordinal=first, payload_count=len(matches), payload_index=index)


def _check(batch, last, current, zero):
    if any(item["status"] != "decoded" for item in batch):
        return "invalid_operand"
    if len(batch) > len({item["field_name"] for item in batch}):
        return "timestamp_collision"
    head, tail = batch[0], batch[-1]
    if len(batch) == 2:
        shared = all(is_u32(head.get(k)) and is_u32(tail.get(k)) and head[k] == tail[k]
                     for k in ("channel_index", "packet_id"))
        if not shared or head["field_name"] != HELD or ROW(tail) - ROW(head) != 1:
            return "nonadjacent_pair"
    held, total = current["held"], current["acquired"]
    if held is None or total is None or zero and held != total:
        return "unseen_first_pair"
    if total <= 0 or not 0 <= held <= min(9, total):
        return "point_range"
    if last and (TIME(head) <= TIME(last) or ROW(head) <= last["last_row_ordinal"]
                 or head["packet_id"] < last["last_packet_id"]):
        return "counter_order"
    return "decoded"


def steps(writes: Iterable[dict], *, basis="conditional_zero") -> Iterator[dict]:
    """Group by actor and clock in first-seen order, retaining physical adjacency."""
    if basis not in {"conditional_zero", "first_write"}:
        raise ValueError("unknown ultimate counter basis")
    changes = defaultdict(list)
    for sample in writes:
        actor, key = SERIES(sample)
        if key in POINTS:
            changes[actor, TIME(sample)].append(sample)
    history = {}
    for (actor, clock), group in changes.items():
        last = history.get(actor)
        prior = last if last and last["status"] == "decoded" else None
        zero = last is None and basis == "conditional_zero"
        first, final = group[0], group[-1]
        values = {r["field_name"]: r["value"] for r in group}
        current = dict(actor_net_guid=actor, time_ms=clock, channel_index=first.get("channel_index"),
                       first_row_ordinal=ROW(first), last_row_ordinal=ROW(final), basis=basis,
                       first_packet_id=first["packet_id"], last_packet_id=final["packet_id"],
                       previous_row_ordinal=prior and prior["last_row_ordinal"], zero_origin=False,
                       held_present=HELD in values, acquired_present=ACQUIRED in values,
                       held=values.get(HELD, prior and prior["held"]), acquired=values.get(ACQUIRED, prior and prior["acquired"]),
                       grant=None, held_delta=None, removed=None, half_grant=None)
        current["status"] = _check(group, last, current, zero)
        if current["status"] == "decoded" and (zero or prior):
            gain = current["acquired"] - (prior["acquired"] if prior else 0)
            movement = current["held"] - (prior["held"] if prior else 0)
            debit = gain - movement
            current.update(grant=gain, held_delta=movement, removed=debit, zero_origin=zero,
                           half_grant=debit > 0 and gain == 2 * current["held"] and gain > 0)
            if min(gain, debit) < 0:
                current["status"] = "negative_residual"
        history[actor] = current
        yield current


def _interval(series, begin, end):
    start = bisect_left(series, begin, key=TIME)
    return series[start:bisect_right(series, end, lo=start, key=TIME)]


def _latest(series, stamp):
    position = bisect_right(series, stamp, key=TIME)
    return series[position - 1] if position else None


class History:
    """One ordered index per signal. Ambiguity taints only the affected series."""

    def __init__(self, writes, balances):
        self.series, self.decreases = defaultdict(list), defaultdict(list)
        self.unordered, self.collisions = set(), set()
        for write in writes:
            key = SERIES(write)
            records = self.series[key]
            if records:
                last = records[-1]
                if TIME(last) == TIME(write):
                    self.collisions.add((key, TIME(last)))
                if (TIME(last) > TIME(write) or last["packet_id"] > write["packet_id"]
                        or ROW(last) >= ROW(write)):
                    self.unordered.add(key)
            records.append(write)
        for point in balances:
            actor, delta = point["actor_net_guid"], point["held_delta"]
            if (point["status"] == "decoded" and delta is not None and delta < 0
                    and all((actor, name) not in self.unordered for name in POINTS)):
                self.decreases[actor].append(point)

    def _stream(self, key):
        return () if key in self.unordered else self.series.get(key, ())

    def _valid(self, sample):
        if sample is None or sample["status"] != "decoded":
            return False
        key = SERIES(sample)
        return key not in self.unordered and (key, TIME(sample)) not in self.collisions

    def compare(self, saved):
        stream = self._stream(SERIES(saved))
        here, next_ms = (_latest(stream, TIME(saved) + d) for d in (0, 1))

        def agrees(row):
            return (self._valid(row) and row["value"] == saved["value"]
                    and row.get("object_net_guid") == saved.get("object_net_guid"))

        match, later = agrees(here), agrees(next_ms)
        return dict(result="cp_exact" if match else "cp_next_one" if later else "cp_gap",
                    through_row_ordinal=here and ROW(here), next_one_row_ordinal=next_ms and ROW(next_ms),
                    through_equal=match, next_one_equal=later, overshoot=match and not later)

    def corroborate(self, actor, ms, *, delay=WINDOW_MS):
        flags = self._stream((actor, ACTIVE))
        left, edge = _latest(flags, ms - 1), _latest(flags, ms)
        state = edge["value"] if self._valid(edge) else None
        rising = [ROW(r) for r in _interval(flags, ms, ms + delay) if self._valid(r) and r["value"]]
        drops = _interval(self.decreases.get(actor, ()), ms, ms + WINDOW_MS)
        return dict(flag_window_ms=delay, held_decrease_window_ms=WINDOW_MS,
                    prior_flag=left["value"] if self._valid(left) else None, prior_flag_row_ordinal=left and ROW(left),
                    flag_at_start=state, flag_at_start_row_ordinal=edge and ROW(edge),
                    true_row_ordinals=rising, held_decrease_row_ordinals=[r["first_row_ordinal"] for r in drops],
                    corroborated=state is True or bool(rising))

    def spans(self, events):
        uses = defaultdict(list)
        for event in events:
            if event["status"] == "decoded":
                uses[event["player_state_net_guid"]].append(event)
        for sequence in uses.values():
            sequence.sort(key=TIME)
        for (actor, name), flags in self.series.items():
            if name != ACTIVE:
                continue
            start = None
            for flag in chain(flags, (None,)):
                ok = self._valid(flag)
                if ok and flag["value"]:
                    start = start or flag
                    continue
                if start is None:
                    continue
                close = TIME(flag) if ok else None
                until = TIME(flag) - int(not ok) if flag else None
                candidates = _interval(uses[actor], TIME(start) - WINDOW_MS, until if until is not None else 0xFFFFFFFF)
                yield dict(actor_net_guid=actor, start_ms=TIME(start), start_row_ordinal=ROW(start), end_ms=close,
                           end_row_ordinal=ROW(flag) if ok else None, interrupted=flag is not None and not ok,
                           association_lead_ms=WINDOW_MS, association_through_ms=until,
                           event_row_ordinals=[e["event_row_ordinal"] for e in candidates],
                           active_event_row_ordinals=[e["event_row_ordinal"] for e in candidates
                                                      if TIME(start) <= TIME(e) != close])
                start = None


def claims(events: Iterable[dict]) -> int:
    by_debit = Counter(row for item in events if item["status"] == "decoded"
                       for row in item["evidence"]["held_decrease_row_ordinals"])
    return by_debit.total() - len(by_debit)
