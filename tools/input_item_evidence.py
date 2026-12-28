"""Inventory and event comparisons for the six measured controller input tags."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict

from input_item_runs import runs
from life_events import Events
from wire_bits import WireError

CALL_KEYS = (
    "calls", "same_time_next", "same_time_next_packet", "same_time_next_repeat",
    "same_time_next_item0", "same_time_next_same_item0", "same_time_next_nonitem",
    "same_time_next_adjacent", "round_500", "round_shifted", "death_500", "death_shifted",
    "prior_equal", "prior_missing", "next_equal_100", "next_equal_now", "neither",
)
RUN_KEYS = (
    "runs", "calls", "single", "single_time", "ended", "item0", "same_item0", "item0_7_8",
    "item0_now", "item0_100", "same_item0_100", "first_round_500", "first_death_500",
    "first_next_equal_100", "last_next_equal_100", "item0_prior_at_follow",
    "same_item0_prior_at_first", "same_item0_prior_at_follow", "same_item0_changed_between",
    "different_item0_prior_matches", "different_item0_prior_at_follow",
    "different_item0_changed_between", "item0_new_after_follow", "item0_without_write",
    "body_between", "body_same_ms", "body_unchanged", "alternate_between", "alternate_same_ms", "unconfirmed",
)
SHIFT_MS = 2000


def _near(events, time):
    """Last event in the closed 500 ms window, including timestamp ties."""
    end = bisect_right(events, time, key=lambda pair: pair[0])
    if end and time - events[end - 1][0] <= 500:
        return events[end - 1][1]
    return None


def _ordinal(record):
    return record["data_parameter"]["physical_row_ordinal"]


def _time(record):
    return record["identity"]["time_ms"]


def _point(record):
    return {"data_row_ordinal": _ordinal(record), "time_ms": _time(record),
            "packet_id": record["identity"]["packet_id"]}


def _item0(event):
    """A non-null tag-4 reference with trailer byte zero."""
    return event["tag"] == 4 and not event["trailer"] and event["item_net_guid"] != 0


def _equals(write, item):
    return write is not None and write["item_net_guid"] == item


def _next_matches(write, record):
    return (_equals(write, record["input"]["item_net_guid"])
            and 0 <= write["time_ms"] - _time(record) <= 100)


class Evidence:
    """Count all calls, keeping both trailer values as comparison groups."""

    def __init__(self, equipment, events, *, alternate=None):
        self.gear = equipment
        self.alternate = alternate
        self.rounds = []
        self.deaths = defaultdict(list)
        if not isinstance(events, Events):
            events = Events(events)
        for event in events.records:
            if event["status"] != "decoded":
                raise WireError("item_event")
            point = event["time_ms"], event["event_row_ordinal"]
            if event["group"] == "roundStarted":
                self.rounds.append(point)
            elif event["group"] == "characterDeath":
                self.deaths[event["word1"]].append(point)
        for times in self.deaths.values():
            times.sort()
        self.counts = Counter(calls=0, tag4=0, writes=equipment.count, clears=equipment.clears,
                              trailer1=0, runs=0)
        self.calls = {k: Counter(dict.fromkeys(CALL_KEYS, 0)) for k in ("null_0", "null_1", "item_0", "item_1")}
        self.runs = {k: Counter(dict.fromkeys(RUN_KEYS, 0)) for k in ("null", "item")}
        self._previous = {}

    def _compare_next(self, body, record):
        previous = self._previous.pop(body, None)
        if previous is None:
            return
        first, counts = previous
        if _time(record) != _time(first):
            return
        event = record["input"]
        match = event.get("item_net_guid") == first["input"]["item_net_guid"]
        counts["same_time_next"] += 1
        counts["same_time_next_packet"] += record["identity"]["packet_id"] == first["identity"]["packet_id"]
        counts["same_time_next_repeat"] += event["tag"] == 4 and event["trailer"] and match
        counts["same_time_next_item0"] += _item0(event)
        counts["same_time_next_same_item0"] += _item0(event) and match
        counts["same_time_next_nonitem"] += event["tag"] != 4
        counts["same_time_next_adjacent"] += _ordinal(record) == _ordinal(first) + 2

    def _bracket(self, body, record):
        prior, after = self.gear.bracket(body, _ordinal(record))
        time, packet = _time(record), record["identity"]["packet_id"]
        if ((prior and (prior["time_ms"] > time or prior["packet_id"] > packet))
                or (after and (after["time_ms"] < time or after["packet_id"] < packet))):
            raise WireError("item_inventory_order")
        return prior, after

    def _observe(self, record):
        self.counts["calls"] += 1
        body = record["association"]["character_net_guid"]
        self._compare_next(body, record)
        event = record["input"]
        if event["tag"] != 4:
            return
        self.counts["tag4"] += 1
        self.counts["trailer1"] += event["trailer"]
        item = event["item_net_guid"]
        key = ("item_" if item else "null_") + str(int(event["trailer"]))
        counts = self.calls[key]
        counts["calls"] += 1
        self._previous[body] = record, counts
        prior, after = self._bracket(body, record)
        time = _time(record)
        counts["prior_missing"] += prior is None
        counts["prior_equal"] += _equals(prior, item)
        counts["next_equal_100"] += _next_matches(after, record)
        counts["next_equal_now"] += _equals(after, item) and after["time_ms"] == time
        counts["neither"] += not (_equals(prior, item) or _next_matches(after, record))
        for label, times in (("round", self.rounds), ("death", self.deaths.get(body, ()))):
            counts[label + "_500"] += _near(times, time) is not None
            counts[label + "_shifted"] += _near(times, time + SHIFT_MS) is not None

    def _confirmation(self, body, record, first, item, before, after):
        if _equals(before, item) and before["physical_row_ordinal"] > first:
            mode, write = "body_between", before
        elif _equals(after, item) and after["time_ms"] == _time(record):
            mode, write = "body_same_ms", after
        elif _equals(before, item) and before["physical_row_ordinal"] < first:
            mode, write = "body_unchanged", before
        else:
            if self.alternate:
                proof = self.alternate.match(self.gear, record["identity"], _ordinal(record), first,
                                             record["association"]["state_net_guid"], body, item)
                if proof:
                    return proof
            return dict(mode="unconfirmed", equipment_row_ordinal=None)
        return dict(mode=mode, equipment_row_ordinal=write["physical_row_ordinal"])

    def _following(self, following, body, last, prior, counts, item, first_ordinal):
        if following is None:
            return None
        counts["ended"] += 1
        event = following["input"]
        gap = _time(following) - _time(last)
        before, after = self._bracket(body, following)
        confirmation = None
        if _item0(event):
            target = event["item_net_guid"]
            same = item == target
            present = _equals(before, target)
            written = _next_matches(after, following)
            counts["item0"] += 1
            counts["same_item0"] += same
            counts["item0_7_8"] += gap in (7, 8)
            counts["item0_now"] += gap == 0
            counts["item0_100"] += gap <= 100
            counts["same_item0_100"] += same and gap <= 100
            counts["item0_prior_at_follow"] += present
            counts["same_item0_prior_at_first" if same else "different_item0_prior_matches"] += _equals(prior, target)
            prefix = "same_item0" if same else "different_item0"
            counts[prefix + "_prior_at_follow"] += present
            counts[prefix + "_changed_between"] += present and before["physical_row_ordinal"] > first_ordinal
            counts["item0_new_after_follow"] += written
            counts["item0_without_write"] += not (present or written)
            if same:
                confirmation = self._confirmation(body, following, first_ordinal, target, before, after)
                counts[confirmation["mode"]] += 1
        return {**_point(following), "gap_ms": gap, "tag": event["tag"], "trailer": event.get("trailer"),
                "item_net_guid": event.get("item_net_guid"), "prior": before, "next": after,
                "confirmation": confirmation}

    def sequences(self, records):
        for run in runs(records, observe=self._observe):
            calls = run["calls"]
            first, last = calls[0], calls[-1]
            body = first["association"]["character_net_guid"]
            item = first["input"]["item_net_guid"]
            prior, after = self.gear.bracket(body, _ordinal(first))
            _, after_last = self.gear.bracket(body, _ordinal(last))
            start = _near(self.rounds, _time(first))
            death = _near(self.deaths.get(body, ()), _time(first))
            counts = self.runs["item" if item else "null"]
            self.counts["runs"] += 1
            counts["runs"] += 1
            counts["calls"] += len(calls)
            counts["single"] += len(calls) == 1
            counts["single_time"] += _time(first) == _time(last)
            counts["first_round_500"] += start is not None
            counts["first_death_500"] += death is not None
            counts["first_next_equal_100"] += _next_matches(after, first)
            counts["last_next_equal_100"] += _next_matches(after_last, last)
            following = self._following(run["following"], body, last, prior, counts, item, _ordinal(first))
            yield {
                "player_id": first["player_id"], "state_net_guid": first["association"]["state_net_guid"],
                "character_net_guid": body, "item_net_guid": item, "first": _point(first), "last": _point(last),
                "data_row_ordinals": [_ordinal(r) for r in calls],
                "raw_bits_hex": first["data_parameter"]["raw_bits_hex"],
                "bit_count": first["data_parameter"]["bit_count"],
                "round_event_ordinal": start, "death_event_ordinal": death,
                "prior": prior, "next": after, "next_after_last": after_last, "following": following,
            }
