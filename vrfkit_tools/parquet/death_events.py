"""Conservative event-time pawn resolution and non-greedy kill joins."""
from __future__ import annotations

import math
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from operator import itemgetter

from ..wire import (ACTOR_COORDINATES, VALUE_COLUMNS, InputError, exact_ref, is_u32, raw_hex,
                    require_u32_keys)
from .events import event_candidate, event_issue

MAPPING_COLUMNS = (*ACTOR_COORDINATES, "object_net_guid", "group_path", "field_name", *VALUE_COLUMNS,
                   "bit_count", "raw_bits")
LAG = 50
_CLOCK = itemgetter("time_ms", "packet_id")
STATUSES = (
    "absent_reference", "null_reference", "unvalidated_payload", "resolved",
    "lifecycle_time_regression", "event_time_lifecycle_boundary", "no_prior_actor_open",
    "ambiguous_actor_lifecycle", "actor_closed", "non_character_actor",
    "event_time_mapping_boundary", "no_prior_player_state", "ambiguous_player_state",
    "untyped_player_state", "null_player_state",
)


@dataclass(slots=True)
class Boundary:
    clock: tuple[int, int]
    event: str
    group: str
    index: int
    channels: list = field(default_factory=list)


def _latest(items, key):
    newest = max(map(key, items))
    return [item for item in items if key(item) == newest]


class ActorIdentityIndex:
    """Track all openings, including reused GUIDs. A wake retains the prior lifetime."""
    def __init__(self, actors, mappings):
        self.wakes = 0
        self.invalid = set()
        self.lives = defaultdict(list)
        self.writes = defaultdict(list)
        previous = {}
        asleep, active = set(), set()
        for i, row in enumerate(actors):
            actor, kind = row["actor_net_guid"], row["event"]
            if actor is None:
                continue
            require_u32_keys(i, row, "actors", "actor_net_guid")
            if "channel_index" in row:
                require_u32_keys(i, row, "actors", "channel_index")
            if kind not in ("open", "close", "dormant"):
                raise InputError("invalid actor event")
            clock = _CLOCK(row)
            if not all(map(is_u32, clock)):
                self.invalid.add(actor)
                continue
            if actor in previous and any(a < b for a, b in zip(clock, previous[actor])):
                self.invalid.add(actor)
            previous[actor] = clock
            if kind == "dormant":
                if actor in active:
                    asleep.add(actor)
                continue
            history = self.lives[actor]
            channel = (*clock, row.get("channel_index"))
            group = row["class_path"]
            wake = actor in asleep
            asleep.discard(actor)
            if kind == "close":
                active.discard(actor)
            else:
                active.add(actor)
                if wake:
                    if history[-1].event == "open" and history[-1].group == group:
                        history[-1].channels.append(channel)
                        self.wakes += 1
                        continue
                    kind = "conflict"
            history.append(Boundary(clock, kind, group, i, [channel]))
        for i, row in mappings:
            if row["object_net_guid"] is not None or row["field_name"] != "PlayerState":
                continue
            require_u32_keys(i, row, "fields", "actor_net_guid")
            if any(row[key] is not None and not is_u32(row[key]) for key in (*ACTOR_COORDINATES, "value_i64")):
                raise InputError("invalid PlayerState identity")
            self.writes[row["actor_net_guid"]].append(dict(row, source_row=i))

    @classmethod
    def read(cls, export, *, mappings=None):
        required = ("time_ms", "packet_id", "actor_net_guid", "event", "class_path")
        actors = export.records("actors", (*required, "channel_index"), required=required)
        if mappings is None:
            mappings = export.fields(["PlayerState"], columns=MAPPING_COLUMNS)
        return cls((row for _, row in actors), mappings)

    def _candidates(self, actor, opened, end):
        rows = []
        uncertain = False
        start, packet = opened.clock
        for row in self.writes.get(actor, ()):
            when, seq = _CLOCK(row)
            if row["group_path"] != opened.group or when is not None and when > end:
                continue
            if when is None or seq is None:
                uncertain = True
                continue
            if when < start or seq < packet:
                uncertain |= when > start or seq > packet
                continue
            channel = next(c for t, p, c in reversed(opened.channels) if when >= t and seq >= p)
            if channel is not None and channel != row.get("channel_index"):
                uncertain = True
            if rows and (rows[-1]["time_ms"] > when or rows[-1]["packet_id"] > seq):
                uncertain = True
            rows.append(row)
        return rows, uncertain

    def resolve(self, guid, timestamp):
        result = {"pawn_ref": guid, "player_state_ref": None}

        def issue(reason):
            return dict(result, status=reason)

        if guid is None:
            return issue("absent_reference")
        if not is_u32(guid) or not is_u32(timestamp):
            raise InputError("invalid death event coordinates")
        if not guid:
            return issue("null_reference")
        if guid in self.invalid:
            return issue("lifecycle_time_regression")
        history = self.lives.get(guid, ())
        if any(b.clock[0] == timestamp for b in history):
            return issue("event_time_lifecycle_boundary")
        options = [b for b in history if b.clock[0] < timestamp]
        if not options:
            return issue("no_prior_actor_open")
        last = _latest(options, lambda b: b.clock)
        if len(last) != 1 or last[0].event == "conflict":
            return issue("ambiguous_actor_lifecycle")
        opened = last[0]
        if opened.event == "close":
            return issue("actor_closed")
        result.update(actor_class=opened.group, actor_open_row=opened.index)
        if not (opened.group or "").startswith("/Game/Characters/"):
            return issue("non_character_actor")
        candidates, conflict = self._candidates(guid, opened, timestamp)
        if not candidates:
            return issue("no_prior_player_state")
        if any(row["time_ms"] == timestamp for row in candidates):
            return issue("event_time_mapping_boundary")
        newest = _latest(candidates, _CLOCK)
        choices = {row["value_i64"] for row in newest}
        if conflict or len(choices) != 1:
            return issue("ambiguous_player_state")
        result.update(mapping_field_rows=[r["source_row"] for r in newest], mapping_time_ms=newest[0]["time_ms"],
                      mapping_packet_id=newest[0]["packet_id"])
        value = choices.pop()
        if value is None:
            return issue("untyped_player_state")
        for row in newest:
            if (any(row[col] is not None for col in VALUE_COLUMNS[1:])
                    or exact_ref(row["raw_bits"], row["bit_count"]) != value):
                raise InputError("unverified PlayerState projection")
        return dict(result, player_state_ref=value, status="resolved") if value else issue("null_player_state")


def resolve_round(rounds, at):
    def missing(reason):
        return {"round_number": None, "status": reason}

    if not is_u32(at):
        return missing("invalid_event_time")
    if any(not is_u32(row["time1"]) for row in rounds):
        return missing("unorderable_round")
    if any(row["time1"] == at for row in rounds):
        return missing("event_time_round_boundary")
    options = [row for row in rounds if row["time1"] < at]
    if not options:
        return missing("no_prior_round")
    latest = _latest(options, itemgetter("time1"))
    if len(latest) != 1:
        return missing("ambiguous_round")
    start, = latest
    result = missing("unvalidated_round") if start["payload_issue"] else dict(status="resolved", round_number=start["word0"])
    return dict(result, round_event_row_ordinal=start["event_row_ordinal"])


def _event(i, row, group):
    result = dict(row, event_row_ordinal=i, payload_issue=event_issue(row, group))
    result["raw_payload_hex"] = raw_hex(result.pop("raw_payload"))
    if isinstance(result.get("payload_seconds"), float) and not math.isfinite(result["payload_seconds"]):
        result["payload_seconds"] = None
    return result


def death_events(source, identity):
    counts = Counter({side + ":" + k: 0 for side in ("killer", "victim") for k in STATUSES})
    starts, deaths = [], []
    for i, row in source.events():
        for group, collection in (("roundStarted", starts), ("characterDeath", deaths)):
            if event_candidate(row, group):
                collection.append(_event(i, row, group))
    for row in deaths:
        row["round_identity"] = resolve_round(starts, row["time1"])
        for side, guid in (("killer", row["word0"]), ("victim", row["word1"])):
            resolved = (dict(status="unvalidated_payload", pawn_ref=guid, player_state_ref=None)
                        if row["payload_issue"] else identity.resolve(guid, row["time1"]))
            row[side + "_identity"] = resolved
            counts[side + ":" + resolved["status"]] += 1
        a, b = (row[s + "_identity"]["player_state_ref"] for s in ("killer", "victim"))
        row["identity_relation"] = ("unresolved" if None in (a, b) else
                                    "same_player_state" if a == b else "distinct_player_states")
    return starts, deaths, dict(counts)


def joinable(row, *, require_instigator=True):
    keys = ["victim_identity", "round_identity"]
    if require_instigator:
        keys.append("killer_identity")
    return row["payload_issue"] is None and all(row[key]["status"] == "resolved" for key in keys)


def match_deaths(deaths, complete_main, *, require_instigator=True):
    """Build both sets of candidates before making any match."""
    events, reverse = defaultdict(list), defaultdict(list)
    candidates = []
    for j, row in enumerate(deaths):
        if joinable(row, require_instigator=require_instigator):
            killer = row["killer_identity"]["player_state_ref"] if require_instigator else None
            events[killer, row["victim_identity"]["player_state_ref"], row["round_identity"]["round_number"]].append(j)
    for i, observation in enumerate(complete_main):
        owner = observation["actor_net_guid"] if require_instigator else None
        data, t = observation["members"], observation.get("time_ms")
        nearby = events.get((owner, data["victim_ref"], data["round_number"]), ())
        possible = [j for j in nearby if type(t) is int and 0 <= t - deaths[j]["time1"] <= LAG]
        candidates.append(possible)
        for j in possible:
            reverse[j].append(i)
    return ([(i, ids[0]) for i, ids in enumerate(candidates) if len(ids) == 1 and len(reverse[ids[0]]) == 1],
            candidates, dict(reverse))
