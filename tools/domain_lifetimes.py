"""One rule for telling an actor's wake-up from a second open.

Dormancy releases an actor's channel but does not end the actor. The export
writes another `open` row when it wakes, possibly on a new channel, and that
row continues the lifetime. An `open` with no `dormant` row since the last
one is still a conflicting reopen (docs/GAMEPLAY_API.md).
"""
from __future__ import annotations

import bisect
from collections import defaultdict
from contextlib import closing
from operator import itemgetter

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from export_scan import is_u32
from wire_bits import (ACTOR_COORDINATES, iter_selected, read_selected, require_u32_keys, text_mask)

END_OF_PACKET = float("inf")
ACTOR_COLUMNS = ("time_ms", "actor_net_guid", "event", "class_path")
_CHANNEL_EVENT = ("time_ms", "packet_id", "channel_index", "event")
CHANNEL_COLUMNS = ["actor_net_guid", *_CHANNEL_EVENT]
LIFETIME_COLUMNS = ["actor_net_guid", "class_path", *_CHANNEL_EVENT]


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


def actor_rows(path, *, batch_size=65536):
    """Actor boundaries in file order, leaving missing clocks for the caller."""
    columns = [*ACTOR_COORDINATES, "event", "class_path"]
    events = pa.array(["open", "close", "dormant"])

    def selected(batch):
        return text_mask(batch, "event", pc.is_in, events)

    with closing(iter_selected(path, columns, selected, batch_size=batch_size,
                               text_columns=("event", "class_path"))) as rows:
        for ordinal, row in rows:
            require_u32_keys(ordinal, row, "actors", "channel_index", "actor_net_guid")
            for key in ("time_ms", "packet_id"):
                if row[key] is not None:
                    require_u32_keys(ordinal, row, "actors", key)
            row["_ordinal"] = ordinal
            yield ordinal, row


def lifecycle_clocks(rows):
    """Physical clocks for strict time joins. Neither clock may go backwards."""
    clocks = []
    duplicate = regressed = False
    for row in rows:
        t, packet = row.get("time_ms"), row.get("packet_id")
        if t is None or packet is None:
            return "missing_lifecycle_clock", []
        if clocks:
            last, previous = clocks[-1]
            regressed |= t < last or packet < previous
            duplicate |= t == last and packet == previous
        clocks.append((t, packet))
    if regressed:
        return "lifecycle_time_regression", clocks
    return ("ambiguous_actor_lifecycle" if duplicate else None), clocks


def class_changed(opening, event):
    """A closing or dormant row may omit the class, but cannot rename it."""
    name = event.get("class_path")
    return name is not None and name != opening.get("class_path")


def replay_openings(rows):
    """Active open after each boundary, up to the first ambiguous transition.

    An actor can move channels on wake. A channel can instead acquire a
    different actor. Neither permits the same actor to change class on wake.
    """
    states, active, dormant = [None], None, False
    for i, row in enumerate(rows):
        same_actor = active is not None and row.get("actor_net_guid") == active.get("actor_net_guid")
        same_pair = same_actor and row["channel_index"] == active["channel_index"]
        if row["event"] == "open":
            if active and (not dormant or same_actor and row.get("class_path") != active.get("class_path")):
                return states, i, "reopen_without_close"
            if not same_pair:
                active = row
            dormant = False
        elif row["event"] == "close":
            if active is None:
                return states, i, "close_without_open"
            if not same_pair or class_changed(active, row):
                return states, i, "close_identity_mismatch"
            active, dormant = None, False
        elif row["event"] == "dormant" and active is not None:
            if not same_pair or class_changed(active, row):
                return states, i, "dormant_identity_mismatch"
            dormant = True
        states.append(active)
    return states, None, None


def channel_opening(entries, row, *, allow_close=False, allow_open_packet=False, require_channel=True):
    """Return the channel's physical open for one unambiguous actor lifetime.

    RPC evidence requires a channel as well as an actor. Preserve the
    opening-packet and close rules of the caller, including across a wake.
    A reduced actor table without channel numbers can still bound writes
    by the two clocks and the actor's observed dormancy intervals.
    """
    coordinates = ("actor_net_guid", "time_ms", "packet_id")
    if require_channel:
        coordinates += ("channel_index",)
    if not all(is_u32(row[k]) for k in coordinates):
        return None
    opening = active = last = None
    asleep = closed = False
    for ordinal, event in entries:
        time, packet = event["time_ms"], event["packet_id"]
        if (closed or not all(is_u32(event[k]) for k in coordinates)
                or event["actor_net_guid"] != row["actor_net_guid"]
                or last and (time < last[0] or packet < last[1])):
            return None
        last = time, packet
        if event["event"] == "open":
            if opening and (not asleep or opening.get("class_path") != event.get("class_path")):
                return None
            opening, asleep = event, False
            if time <= row["time_ms"] and packet <= row["packet_id"]:
                active = (ordinal, event)
        elif (not opening or class_changed(opening, event)
              or require_channel and event["channel_index"] != opening["channel_index"]):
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
    if not active or (require_channel and active[1]["channel_index"] != row["channel_index"]):
        return None
    if not allow_open_packet and active[1]["packet_id"] == row["packet_id"]:
        return None
    return active


def boundary_rows(path, *extra, channels=None):
    """Actor events in lifetime order, folding wakes into the initial open.

    Resolve dormancy after sorting each actor. Legacy exports can omit the
    packet or channel. A later timestamp cannot precede a known earlier packet.
    """
    with pq.ParquetFile(path, pre_buffer=False) as source:
        available = source.schema_arrow.names
    optional = ("packet_id", "channel_index")
    columns = [*ACTOR_COLUMNS, *extra, *(key for key in optional if key in available)]
    wanted = pa.array(["open", "dormant", "close"])
    table = read_selected(path, columns, lambda b: text_mask(b, "event", pc.is_in, wanted),
                          u32_keys=("actor_net_guid", "time_ms"), nullable_u32=optional,
                          text_columns=("event", "class_path"))
    for key in optional:
        if key not in table:
            table[key] = [None] * len(table["event"])
    order = (*CHANNEL_COLUMNS, "class_path", *extra)
    histories = defaultdict(list)
    for guid, time, packet, *record in zip(*(table[k] for k in order), strict=True):
        histories[guid].append((time, -1 if packet is None else packet, *record))
    dormancy = Dormancy()
    for guid, events in histories.items():
        active = previous = None
        for time, packet, channel, event, name, *values in sorted(events, key=itemgetter(0, 1)):
            if packet != -1:
                if previous and time != previous[0] and packet <= previous[1]:
                    raise ValueError("inconsistent actor time and packet order")
                previous = time, packet
            wake = dormancy.continues(guid, event)
            if active and (wake or event != "open"):
                if (name and active[0] and name != active[0]) or (not wake and channel != active[1]):
                    raise ValueError("inconsistent actor class or channel")
            if event == "open":
                active = (active[0] if wake else name), channel
            elif event == "close":
                active = None
            if channels is not None:
                order = -1 if event == "open" else END_OF_PACKET
                position = (time, order if packet == -1 else packet, order)
                channels[guid].append((position, event, channel if "channel_index" in available else -1))
            if not wake:
                yield guid, event, time, name, None if packet == -1 else packet, *values


def actor_boundaries(path, *, channels=None):
    """One timeline of lifetime boundaries per GUID. A wake continues its open.

    Opens precede the fields of a packet and closes follow them. On a legacy
    export without actor packet IDs the same rule covers the whole millisecond.
    """
    events = defaultdict(list)
    for guid, event, time, name, packet in boundary_rows(path, channels=channels):
        if event == "dormant":
            continue
        order = -1 if event == "open" else END_OF_PACKET
        events[guid].append(((time, order if packet is None else packet, order), event, name))
    for history in events.values():
        history.sort(key=itemgetter(0))
    if channels is not None:
        for history in channels.values():
            history.sort(key=itemgetter(0))
    return events


def lifetime_index(history, position):
    """Number of actor boundaries through a field's (time, packet, ordinal)."""
    return bisect.bisect_right(history, position, key=itemgetter(0))


def channel_matches(history, position, channel):
    """True for the active channel, None for a legacy open without a channel."""
    index = lifetime_index(history, position)
    if not index:
        return False
    (start, packet, _), event, opened = history[index - 1]
    if event != "open" or packet > position[1] or packet == position[1] and start != position[0]:
        return False
    if index < len(history):
        (end, last, _), closing, _ = history[index]
        if last != -1 and (last < position[1] or last == position[1] and (end != position[0] or closing == "open")):
            return False
    if opened == -1:
        return None
    return is_u32(channel) and opened == channel
