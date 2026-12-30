"""Actor lifetimes, with physical row ordinals and independent packet and time clocks."""

from __future__ import annotations

from bisect import bisect_right
from collections import defaultdict
from collections.abc import Hashable, Iterable, Iterator, Sequence
from operator import itemgetter

from .columnar import records
from .errors import require
from .json_io import PathArg
from .privacy import unsigned

_POSITION = itemgetter(0)
END_OF_PACKET = float("inf")
ACTOR_COLUMNS = ("time_ms", "actor_net_guid", "event", "class_path")
CHANNEL_COLUMNS = ["actor_net_guid", "time_ms", "packet_id", "channel_index", "event"]
LIFETIME_COLUMNS = ["actor_net_guid", "class_path", *CHANNEL_COLUMNS[1:]]
BOUNDARIES = ("open", "dormant", "close")


class Dormancy:
    """A dormant actor can resume on another channel within its original life."""

    def __init__(self) -> None:
        self._sleeping: dict[Hashable, bool] = {}
        self.wakes = 0

    def continues(self, actor: Hashable, event: str) -> bool:
        if event == "close":
            self._sleeping.pop(actor, None)
        elif event == "dormant" and actor in self._sleeping:
            self._sleeping[actor] = True
        elif event == "open":
            resumed = self._sleeping.get(actor, False)
            self._sleeping[actor] = False
            self.wakes += int(resumed)
            return resumed
        return False


def lifecycle_clocks(rows: Iterable[dict]) -> tuple[str | None, list[tuple[int, int]]]:
    clocks: list[tuple[int, int]] = []
    reason = None
    for row in rows:
        time, packet = row.get("time_ms"), row.get("packet_id")
        if time is None or packet is None:
            return "missing_lifecycle_clock", []
        if clocks:
            prev_time, prev_packet = clocks[-1]
            if prev_time > time or prev_packet > packet:
                reason = "lifecycle_time_regression"
            elif not reason and clocks[-1] == (time, packet):
                reason = "ambiguous_actor_lifecycle"
        clocks.append((time, packet))
    return reason, clocks


def class_changed(opening: dict, event: dict) -> bool:
    return event.get("class_path") is not None and event["class_path"] != opening.get("class_path")


def replay_openings(rows: Iterable[dict]) -> tuple[list[dict | None], int | None, str | None]:
    """Index a channel or actor until the first inconsistent transition."""
    current: dict | None = None
    states: list[dict | None] = [current]
    asleep = False
    for index, row in enumerate(rows):
        event = row["event"]
        actor = current is not None and current.get("actor_net_guid") == row.get("actor_net_guid")
        pair = current is not None and actor and current["channel_index"] == row["channel_index"]
        if event == "open":
            if current and (not asleep or actor and current.get("class_path") != row.get("class_path")):
                return states, index, "reopen_without_close"
            if not pair:
                current = row
            asleep = False
        elif event in ("dormant", "close"):
            if current is None and event == "close":
                return states, index, "close_without_open"
            if current and (not pair or class_changed(current, row)):
                return states, index, event + "_identity_mismatch"
            asleep = event == "dormant" and current is not None
            if event == "close":
                current = None
        states.append(current)
    return states, None, None


def channel_opening(
    entries: Iterable[tuple[int, dict]],
    row: dict,
    *,
    allow_close: bool = False,
    allow_open_packet: bool = False,
    require_channel: bool = True,
) -> tuple[int, dict] | None:
    """Bind a write to a single lifetime. Later conflicting evidence invalidates the join."""
    coords = ["time_ms", "packet_id", "actor_net_guid"]
    if require_channel:
        coords.append("channel_index")
    if any(not unsigned(row.get(key)) for key in coords):
        return None
    selected = start = None
    dormant = ended = False
    previous = (-1, -1)
    for ordinal, edge in entries:
        if ended or any(not unsigned(edge.get(key)) for key in coords):
            return None
        time, packet = edge["time_ms"], edge["packet_id"]
        if edge["actor_net_guid"] != row["actor_net_guid"] or time < previous[0] or packet < previous[1]:
            return None
        previous = time, packet
        event = edge["event"]
        if event == "open":
            if start and (not dormant or start.get("class_path") != edge.get("class_path")):
                return None
            start, dormant = edge, False
            if time <= row["time_ms"] and packet <= row["packet_id"]:
                selected = ordinal, edge
            continue
        if not start or class_changed(start, edge):
            return None
        if require_channel and edge["channel_index"] != start["channel_index"]:
            return None
        if event == "dormant":
            dormant = True
        elif event == "close" and allow_close:
            ended = True
        else:
            return None
        if time < row["time_ms"] or packet < row["packet_id"]:
            selected = None
    if selected is None:
        return None
    if require_channel and selected[1]["channel_index"] != row["channel_index"]:
        return None
    if not allow_open_packet and selected[1]["packet_id"] == row["packet_id"]:
        return None
    return selected


def _actors(
    path: PathArg, columns: Sequence[str], *, optional: tuple[str, ...] = (), batch_size: int = 65536
) -> Iterator[tuple[int, dict]]:
    for index, row in enumerate(records(path, columns, optional=optional, batch_size=batch_size)):
        if row["event"] in BOUNDARIES:
            yield index, row


def actor_rows(path: PathArg, *, batch_size: int = 65536) -> Iterator[tuple[int, dict]]:
    for index, row in _actors(path, LIFETIME_COLUMNS, batch_size=batch_size):
        require(unsigned(row["actor_net_guid"]) and unsigned(row["channel_index"]))
        require(all(row[k] is None or unsigned(row[k]) for k in ("time_ms", "packet_id")))
        yield index, dict(row, _ordinal=index)


def _position(time: int, packet: int | None, event: str) -> tuple:
    edge = -1 if event == "open" else END_OF_PACKET
    return time, edge if packet is None else packet, edge


def boundary_rows(path: PathArg, *extra: str, channels: dict | None = None) -> Iterator[tuple]:
    optional = ("packet_id", "channel_index")
    groups = defaultdict(list)
    for _, row in _actors(path, (*ACTOR_COLUMNS, *extra), optional=optional):
        require(all(unsigned(row[k]) for k in ("time_ms", "actor_net_guid")))
        require(all(row.get(k) is None or unsigned(row[k]) for k in optional))
        packet = row.get("packet_id")
        groups[row["actor_net_guid"]].append((row["time_ms"], -1 if packet is None else packet, row))
    tracker = Dormancy()
    for guid, events in groups.items():
        previous = active = None
        for time, order, row in sorted(events, key=itemgetter(0, 1)):
            event, name = row["event"], row["class_path"]
            packet, channel = row.get("packet_id"), row.get("channel_index")
            if packet is not None:
                require(
                    not previous or time == previous[0] or order > previous[1], "inconsistent packet order"
                )
                previous = time, order
            wake = tracker.continues(guid, event)
            if active and (wake or event != "open"):
                require(not name or not active[0] or name == active[0], "actor class changed")
                require(wake or channel == active[1], "actor channel changed")
            if event == "open":
                active = (active[0] if wake and active is not None else name, channel)
            elif event == "close":
                active = None
            if channels is not None:
                channels.setdefault(guid, []).append(
                    (_position(time, packet, event), event, row.get("channel_index", -1))
                )
            if not wake:
                yield (guid, event, time, name, packet, *(row[k] for k in extra))


def actor_boundaries(path: PathArg, *, channels: dict | None = None) -> dict:
    events = defaultdict(list)
    for guid, event, time, name, packet in boundary_rows(path, channels=channels):
        if event != "dormant":
            events[guid].append((_position(time, packet, event), event, name))
    for histories in (events, channels or {}):
        for history in histories.values():
            history.sort(key=_POSITION)
    return events


def lifetime_index(history: Sequence[tuple], position: tuple) -> int:
    return bisect_right(history, position, key=_POSITION)


def channel_matches(history: Sequence[tuple], position: tuple, channel: int | None) -> bool | None:
    stop = lifetime_index(history, position)
    if stop == 0:
        return False
    (time, packet, _), event, expected = history[stop - 1]
    if event != "open" or packet > position[1] or (packet == position[1] and time != position[0]):
        return False
    if stop != len(history):
        (end, last, _), following, _ = history[stop]
        if last != -1 and (
            last < position[1] or (last == position[1] and (end != position[0] or following == "open"))
        ):
            return False
    return None if expected == -1 else unsigned(channel) and channel == expected
