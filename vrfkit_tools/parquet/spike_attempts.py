"""Timed bomb state machine and corroborated attempts between replicated writes."""
from __future__ import annotations

import math
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from itertools import groupby

from ..wire import (VALUE_COLUMNS, InputError, check_typed_column, empty_payload, optional_scalar,
                    require_field_keys, valid_window, vector_double)
from . import spike_clock, spike_events as rpc
from .movement_evidence import LAST, Boundaries, lifetime_index
from .reader import group_slots, label_masks, match_labels, projected_file, union
from .spike_clock import INITIAL, TIMER, Clock

PROPERTIES = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path", "field_name",
              "bit_count", "raw_bits", *VALUE_COLUMNS)
EVENTS = "Comp_BombEvents_C_ClassNetCache"
DESTINATION = "BombDestination_C_ClassNetCache"
TIMED = "TimedBomb.TimedBomb_C"
UNRESOLVED = "__vrfkit_unresolved"
BOUNDS = {rpc.STATE: "enum", rpc.DEFUSER: "ref", rpc.SECTION: "int", rpc.PROGRESS: "float",
          TIMER: "float", rpc.FLAG: "bool", rpc.SITE: "enum", INITIAL: "bool"}
SPECIAL = {rpc.PLANTER_KILLED: "planter killed notifications", rpc.DEFUSER_KILLED: "defuser killed notifications",
           rpc.EXPLODE: "explosion RPC calls"}
MEMBERS = {fn: {name: {"PlantSite": "enum", "PlantLocation": "vector", "Progress": "float",
                       "CheckpointNumber": "int"}.get(name, "ref") for name, _ in args}
           for fn, args in rpc.ARGS.items() if fn.startswith(("BombPlant", "BombDefuse")) or fn == rpc.EXPLODE}
MEMBERS[rpc.STOP] = {}
RESET = {TIMER, rpc.STATE, rpc.DEFUSER, rpc.PROGRESS}
_PLANT_SITES = frozenset((rpc.SITE, rpc.PLANT + ".PlantSite"))


def _probe(beeps):
    import pyarrow.compute as pc

    def group(suffix):
        return match_labels("group_path", suffixes=[suffix])

    def named(*names):
        return match_labels("field_name", names)

    calls = match_labels("field_name", prefixes=(UNRESOLVED, "BombPlant", "BombDefuse", rpc.EXPLODE))
    groups = label_masks("group_path", group(EVENTS), group(TIMED), group(DESTINATION))
    fields = label_masks("field_name", calls, named(*BOUNDS), named(rpc.SITE_EFFECT), named("Instigator"))

    def selected(batch):
        null = pc.is_null
        both = pc.and_kleene
        any_of = pc.or_kleene
        event, bomb, destination = groups(batch)
        call, props, marker, proxy = fields(batch)
        function = both(event, any_of(null(batch["field_name"]), call))
        location = both(destination, marker)
        instigator = both(proxy, null(batch["object_net_guid"]))
        state = both(bomb, props)
        return any_of(any_of(function, location), any_of(instigator, state))

    if not beeps:
        return selected
    return union(selected, match_labels("field_name", prefixes=(spike_clock.BEEP,)),
                 group_slots([rpc.BOMB], [15]), group_slots([spike_clock.CACHE], [1]))


def scalar(row, kind, counts, source):
    value, raw = optional_scalar(row, kind, allow_double=True)
    if value is None:
        counts[source + " rows without a usable value"] += 1
    elif kind == "float" and not math.isfinite(value):
        counts[source + " rows with a non-finite value"] += 1
        return None
    elif kind == "ref" and raw:
        counts[source + " object references read from raw bits"] += 1
    elif row["field_name"] in _PLANT_SITES and value not in rpc.SITE_LETTERS:
        raise InputError("unknown replicated plant site")
    return value


def _vector(row, counts):
    check_typed_column(row, "value_str", "invalid spike vector projection")
    value, status = vector_double(row["value_str"], row["raw_bits"], row["bit_count"])
    reasons = {"raw": "vector rows read from raw bits", "nonfinite": "vector rows with a non-finite value",
               "disagree": "vector rows where typed and raw disagree"}
    if status in reasons:
        counts[reasons[status]] += 1
    return value


def _packet_value(observation, packet):
    return observation[1] if observation and observation[0] == packet else None


@dataclass(slots=True)
class Bomb:
    guid: int
    clock: Clock = field(default_factory=Clock)
    remaining: float | None = None
    section: int | None = None
    active: dict | None = None
    completed: tuple[int, dict] | None = None
    last_defuser: tuple[int, int] | None = None

    def attempt(self, ms, packet, user, origin="state"):
        return dict(bomb_net_guid=self.guid, start_time_ms=ms, start_packet_id=packet,
                    start_source=origin if ms is not None else None, end_time_ms=None, end_packet_id=None,
                    duration_ms=None, outcome=None, defuser_net_guid=user, section_at_start=self.section,
                    sections_written=[], section_at_end=None, checkpoint_numbers=[], time_remaining_at_start=self.remaining,
                    time_remaining_at_end=None, progress_writes=0, progress_first=None, progress_last=None,
                    progress_max=None, bomb_has_been_defused=False)

    def close(self, attempt, ms, packet, outcome):
        start = attempt["start_time_ms"]
        attempt.update(end_time_ms=ms, end_packet_id=packet, outcome=outcome,
                       duration_ms=ms - start if start is not None else None, section_at_end=self.section,
                       time_remaining_at_end=self.remaining)

    def _state(self, row, attempts, counts):
        value, ms, packet = row["value"], row["time_ms"], row["packet_id"]
        who = _packet_value(self.last_defuser, packet)
        self.last_defuser = None
        if value is None:
            return
        self.completed = None
        if value == 1:
            if self.active:
                self.close(self.active, ms, packet, "superseded")
                counts["defuse starts that superseded an open attempt"] += 1
            self.active = self.attempt(ms, packet, who)
            attempts.append(self.active)
            return
        if value not in (0, 2):
            counts["defuse states of another value"] += 1
            return
        if not self.active:
            counts[f"defuse state {value} without an open attempt"] += 1
            if value == 0:
                return
            self.active = self.attempt(None, None, who)
            attempts.append(self.active)
        self.close(self.active, ms, packet, "completed" if value == 2 else "cancelled")
        if value == 2:
            self.completed = packet, self.active
        self.active = None

    def observe(self, row, attempts, counts):
        name, value, packet = row["field_name"], row["value"], row["packet_id"]
        target = self.active or _packet_value(self.completed, packet)
        if name in (TIMER, INITIAL):
            self.clock.observe(row)
            if name == TIMER:
                self.remaining = value
        elif name == rpc.STATE:
            self._state(row, attempts, counts)
        elif name == rpc.DEFUSER:
            self.last_defuser = (packet, value) if value else None
            if value and target:
                if target["defuser_net_guid"] is None:
                    counts["defusers written after the start"] += target is self.active
                    target["defuser_net_guid"] = value
                    self.last_defuser = None
                elif value != target["defuser_net_guid"]:
                    counts["defusers that changed within an attempt"] += 1
        elif name == rpc.SECTION:
            self.section = value
            if target:
                if value is not None:
                    target["sections_written"].append(value)
                if target["outcome"] is not None:
                    target["section_at_end"] = value
        elif value is not None and name == rpc.PROGRESS and target:
            target["progress_writes"] += 1
            if target["progress_first"] is None:
                target["progress_first"] = target["progress_max"] = value
            target["progress_last"] = value
            target["progress_max"] = max(value, target["progress_max"])
        elif value is not None and name == rpc.FLAG:
            if target:
                target["bomb_has_been_defused"] = bool(value)
            else:
                counts["BombHasBeenDefused outside an attempt"] += 1


def _valid_stop(call):
    row = call["params"].get("")
    return bool(row and empty_payload(row) and all(row[k] is None for k in VALUE_COLUMNS))


def _scope(history, at):
    index = lifetime_index(history, at)
    if index and history[index - 1][1:] == ("open", rpc.BOMB):
        return index
    return None


def _instant(start, stop, writes, bomb, events):
    """A pair between successive decreasing clocks, with a direct character open."""
    i, row = writes[0]
    clock = bomb.clock
    if (len(writes) != 1 or bomb.active or bomb.completed or row["field_name"] != TIMER
            or not valid_window(row["raw_bits"], row["bit_count"], 64)
            or not start["last_order"] < stop["order"] <= stop["last_order"] < i
            or not start["packet_id"] < stop["packet_id"] < row["packet_id"] or not clock.initialized
            or clock.last_ms is None or clock.last_ms >= start["time_ms"] or row["value"] is None
            or not 0 < row["value"] < clock.last_s):
        return None
    at = spike_clock.POSITION(start)
    guid, index = row["lifetime"]
    if _scope(events[guid], at) != index:
        return None
    who = start["params"]["Defuser"]
    history = events.get(who, ())
    k = lifetime_index(history, at)
    if not k or history[k - 1][1] != "open" or not (history[k - 1][2] or "").endswith("_PC_C"):
        return None
    attempt = bomb.attempt(start["time_ms"], start["packet_id"], who, "instant")
    bomb.close(attempt, start["time_ms"], stop["packet_id"], "cancelled")
    return attempt


def _restart(calls, writes, bomb, events, who):
    stop, start = calls[:2]
    key = writes[0][1]["lifetime"]
    ms = start["time_ms"]
    if (not bomb.active or who != bomb.active["defuser_net_guid"] or bomb.active["start_time_ms"] >= ms
            or start["packet_id"] < stop["packet_id"] or calls[-1]["last_order"] >= writes[0][0]
            or calls[-1]["packet_id"] > writes[0][1]["packet_id"] or any(r["lifetime"] != key for _, r in writes)):
        return None
    values = {row["field_name"]: row["value"] for _, row in writes}
    if values.get(rpc.PROGRESS) is None or len(values) != len(writes):
        return None
    if len(calls) == 3:
        if (values.keys() != RESET or values[rpc.STATE] != 0 or values[rpc.DEFUSER] != 0
                or values[rpc.PROGRESS] not in (0, 3.5) or (values[TIMER] or 0) <= 0
                or calls[2]["packet_id"] < start["packet_id"] or not _valid_stop(calls[2])
                or _scope(events[key[0]], spike_clock.POSITION(stop)) != key[1]):
            return None
        origin = "instant"
    elif values.keys() - {TIMER, rpc.PROGRESS}:
        return None
    else:
        origin = "restart"
    bomb.close(bomb.active, ms, stop["packet_id"], "cancelled")
    bomb.active = bomb.attempt(ms, start["packet_id"], who, origin)
    return bomb.active


def _between(calls, writes, bombs, events):
    relevant = [call for call in calls if call["rpc"] not in SPECIAL]
    pattern = tuple(c["rpc"] for c in relevant)
    if not writes or pattern not in ((rpc.START, rpc.STOP), (rpc.STOP, rpc.START), (rpc.STOP, rpc.START, rpc.STOP)):
        return None
    key = relevant[0]["key"]
    if not rpc.scoped_call(key) or any(c["key"][:2] != key[:2] or c["key"][4:] != key[4:] for c in relevant[1:]):
        return None
    start, stop = (relevant[pattern.index(fn)] for fn in (rpc.START, rpc.STOP))
    params = start["params"]
    bomb = bombs.get(writes[0][1]["lifetime"])
    if not bomb or not _valid_stop(stop) or params.keys() != {"Defuser"} or not params["Defuser"]:
        return None
    if pattern[0] == rpc.START:
        return _instant(start, stop, writes, bomb, events)
    return _restart(relevant, writes, bomb, events, params["Defuser"])

class Scan:
    """Collect contiguous invocations and apply state after checking each frame's RPCs."""

    def __init__(self, source, counts, *, beeps=False, spawns=None):
        self.counts = counts
        self.actors = Boundaries(source)
        self.beeps = spike_clock.Beeps(source) if beeps else None
        self.calls, self.effects, self.defuses = [], [], []
        self.sites, self.instigators = defaultdict(list), defaultdict(list)
        self.bombs, self.recent = {}, {}
        self.packet = -1
        columns = (*PROPERTIES, "channel_index")
        if beeps:
            columns = (*columns, "handle", "compatible_checksum")
        mask = _probe(beeps)
        if spawns is not None:
            mask = spawns.observe(mask)
        rows = source.fields(columns=columns, required=columns if beeps else PROPERTIES, mask=mask)
        for _, frame in groupby(rows, key=lambda pair: pair[1]["time_ms"]):
            self._frame(frame)

    def _call(self, i, row):
        label = row["field_name"]
        counts = self.counts
        if label is None or label.startswith(UNRESOLVED):
            counts["bomb RPC rows with an unresolved name"] += 1
            return
        fn, _, member = label.partition(".")
        if fn not in MEMBERS:
            counts["bomb RPC unrecognised calls"] += 1
            return
        if member and member not in MEMBERS[fn]:
            counts["bomb RPC unrecognised members"] += 1
            return
        key = rpc.call_key(row)
        current = self.recent.get(fn)
        same = current and current["key"] == key
        if not same or current["last_order"] + 1 != i or member in current["params"]:
            if same and member:
                counts["bomb RPC calls sharing a packet"] += 1
            current = dict(rpc=fn, order=i, time_ms=row["time_ms"], packet_id=row["packet_id"], key=key, params={})
            self.recent[fn] = current
            self.calls.append(current)
            counter = "plant RPC calls" if fn.startswith("BombPlant") else "defuse RPC calls"
            counts[SPECIAL.get(fn, counter)] += 1
        current["last_order"] = i
        if not member:
            value = row
        else:
            kind = MEMBERS[fn][member]
            value = _vector(row, counts) if kind == "vector" else scalar(row, kind, counts, "bomb RPC")
        current["params"][member] = value

    def _state(self, i, row, at):
        guid, name = row["actor_net_guid"], row["field_name"]
        index = _scope(self.actors.events.get(guid, ()), at)
        channel = self.actors.channel_matches(guid, at, row.get("channel_index"))
        if (not index or not guid or guid & 1 or channel is False or row["group_path"] != rpc.BOMB
                or row["object_net_guid"] is not None):
            self.counts["TimedBomb rows outside the actor scope"] += 1
            if self.beeps and name == TIMER:
                raise InputError("incorrect timed bomb clock owner")
            return False
        if channel is None:
            self.counts["TimedBomb rows without channel evidence"] += 1
        row["lifetime"] = guid, index
        row["value"] = scalar(row, BOUNDS[name], self.counts, "TimedBomb")
        if self.beeps and name == TIMER:
            self.beeps.clock(i, row)
        return True

    def _frame(self, frame):
        first, writes, intact = len(self.calls), [], True
        for i, row in frame:
            require_field_keys(i, row)
            ms, packet = row["time_ms"], row["packet_id"]
            path, name = row["group_path"], row["field_name"]
            if packet < self.packet:
                self.counts["rows out of packet order"] += 1
            else:
                self.packet = packet
            if self.beeps and (path == spike_clock.CACHE or (name or "").startswith(spike_clock.BEEP)):
                self.beeps.observe(i, row)
            elif self.beeps and path == rpc.BOMB and row["handle"] == 15 and name != TIMER:
                raise InputError("incorrect timed bomb clock label")
            elif name == "Instigator":
                self.instigators[row["actor_net_guid"]].append(((ms, packet, i), row))
            elif path.endswith(EVENTS):
                self._call(i, row)
            elif path.endswith(DESTINATION):
                self.effects.append((ms, _vector(row, self.counts), row["actor_net_guid"]))
            elif self._state(i, row, (ms, packet, i)):
                writes.append((i, row))
            else:
                intact = False
        if intact and len(self.calls) > first:
            extra = _between(self.calls[first:], writes, self.bombs, self.actors.events)
            if extra:
                key = "same-millisecond defuses" if extra["start_source"] == "instant" else "defuse restarts"
                self.counts[key + " recovered from paired RPCs"] += 1
                self.defuses.append(extra)
        for _, row in writes:
            key = row["lifetime"]
            if key not in self.bombs:
                self.bombs[key] = Bomb(key[0])
            if row["field_name"] == rpc.SITE:
                self.sites[key].append(row["value"])
            self.bombs[key].observe(row, self.defuses, self.counts)

    def finish(self):
        for (guid, index), bomb in self.bombs.items():
            if not bomb.active:
                continue
            history = self.actors.events[guid]
            if index < len(history) and history[index][1] == "close":
                ms, packet, _ = history[index][0]
                bomb.close(bomb.active, ms, packet if packet != LAST else None, "bomb_closed")
                self.counts["defuse attempts ended by the bomb actor closing"] += 1
            else:
                bomb.active.update(outcome="open_at_end", section_at_end=bomb.section, time_remaining_at_end=bomb.remaining)
                self.counts["defuse attempts still open at the end"] += 1


def recovered_starts(source):
    """Guard the reduced rounds projection before looking for additional paired attempts."""
    with projected_file(source.table("fields")) as fields:
        if not source.has("actors") or not set(PROPERTIES).issubset(fields.schema_arrow.names):
            return {}
    scan = Scan(source, Counter())
    return {row["start_time_ms"]: row["start_source"] for row in scan.defuses if row["start_source"] in ("instant", "restart")}
