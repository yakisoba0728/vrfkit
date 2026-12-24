"""Event evidence for reset, resurrection and temporary-death calls."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict

from ability_bindings import Rounds
from extract_kill_ledger import MAX_REPLICATION_LAG_MS, validate_event_payload
from wire_bits import WireError

GROUPS = {
    "roundStarted": (1, 2, "EReplayEventGroup::RoundStart"),
    "switchTeams": (1, 3, "EReplayEventGroup::SwitchTeams"),
    "characterDeath": (2, 8, "EReplayEventGroup::CharacterDeath"),
    "characterUltimateUsed": (1, 11, "EReplayEventGroup::CharacterUltimateUsed"),
}
BY_NAME = {spec[2]: group for group, spec in GROUPS.items()}
BY_TAG = {spec[1]: group for group, spec in GROUPS.items()}
ULTIMATE_LAG_MS = MAX_REPLICATION_LAG_MS
SHIFT_MS = 2000
TEMP_ULTIMATE_WINDOW_MS = 12000
TEMP_DEATH_WINDOW_MS = MAX_REPLICATION_LAG_MS


def _plain(value):
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    return None


def _call_time(call):
    if not isinstance(call, dict):
        raise WireError("life_call")
    time_ms = call.get("time_ms")
    if type(time_ms) is not int:
        raise WireError("life_call_time")
    return time_ms


def _character(call, role):
    body = call.get(role)
    if not isinstance(body, dict):
        raise WireError("life_call_identity")
    guid = body.get("character_net_guid")
    if type(guid) is not int or guid <= 0:
        raise WireError("life_call_identity")
    return guid


def _source_kills(call, key):
    value = call.get(key)
    if value is None:
        return 0
    if type(value) is not int or value < 0:
        raise WireError("life_call_kills")
    return value


class Events:
    """Validated event rows indexed by original event ordinal."""

    def __init__(self, events):
        try:
            rows = list(events)
        except TypeError as exc:
            raise WireError("life_events") from exc
        try:
            self._starts = Rounds(rows).starts
        except (KeyError, TypeError) as exc:
            raise WireError("life_event_row") from exc
        self._round_times = [start["time_ms"] for start in self._starts]
        self.records = []
        switches, deaths, ultimates = [], [], []
        for ordinal, row in enumerate(rows):
            record = self._record(ordinal, row)
            if record is None:
                continue
            self.records.append(record)
            if record["status"] != "decoded":
                continue
            if record["group"] == "switchTeams":
                switches.append(record)
            elif record["group"] == "characterDeath":
                deaths.append(record)
            elif record["group"] == "characterUltimateUsed":
                ultimates.append(record)
        self._switches = sorted(switches, key=lambda r: (r["time_ms"], r["event_row_ordinal"]))
        self._switch_times = [r["time_ms"] for r in self._switches]
        self._deaths = deaths
        self._deaths_by_killer = defaultdict(list)
        self._deaths_by_victim = defaultdict(list)
        for record in deaths:
            self._deaths_by_killer[record["word0"]].append(record)
            self._deaths_by_victim[record["word1"]].append(record)
        self._ultimates = ultimates
        self._ultimates_by_actor = defaultdict(list)
        for record in ultimates:
            self._ultimates_by_actor[record["word0"]].append(record)

    @staticmethod
    def _record(ordinal, row):
        if not isinstance(row, dict):
            return None
        raw_group, raw_name, raw_tag = row.get("group"), row.get("payload_name"), row.get("payload_tag")
        group = raw_group if isinstance(raw_group, str) else None
        name = raw_name if isinstance(raw_name, str) else None
        known_tag = type(raw_tag) is int and raw_tag in BY_TAG
        if group not in GROUPS and name not in BY_NAME and not known_tag:
            return None
        if group in GROUPS:
            expected = group
        elif name in BY_NAME:
            expected = BY_NAME[name]
        else:
            expected = BY_TAG[raw_tag]
        if group != expected:
            status = "event_group"
        else:
            words, tag, payload_name = GROUPS[expected]
            try:
                status = validate_event_payload(row, words, tag, payload_name)
            except (KeyError, TypeError, ValueError):
                status = "event_fields"
            if status is None:
                status = "decoded"
        return {
            "event_row_ordinal": ordinal,
            "time_ms": _plain(row.get("time1")),
            "group": group,
            "word0": _plain(row.get("word0")),
            "word1": _plain(row.get("word1")),
            "status": status,
        }

    def _start(self, time_ms):
        pos = bisect_right(self._round_times, time_ms) - 1
        return self._starts[pos] if pos >= 0 else None

    def _switch_at(self, start_time, time_ms):
        low = bisect_left(self._switch_times, start_time)
        high = bisect_right(self._switch_times, time_ms)
        if low >= high:
            return None
        latest = self._switch_times[high - 1]
        tied = [r["event_row_ordinal"] for r in self._switches[low:high] if r["time_ms"] == latest]
        return tied[0] if len(tied) == 1 else tied

    def _ultimate_rows(self, actor, low, high):
        return [r["event_row_ordinal"] for r in self._ultimates_by_actor.get(actor, ())
                if low <= r["time_ms"] <= high]

    def at(self, time_ms):
        if type(time_ms) is not int:
            raise WireError("life_event_time")
        start = self._start(time_ms)
        if start is None:
            return {"round": None, "round_age_ms": None, "round_event_row": None,
                    "switch_event_row": None}
        return {
            "round": start["round"],
            "round_age_ms": time_ms - start["time_ms"],
            "round_event_row": start["event_row_ordinal"],
            "switch_event_row": self._switch_at(start["time_ms"], time_ms),
        }

    def resurrection(self, call):
        time_ms = _call_time(call)
        caster = _character(call, "caster")
        target = _character(call, "target")
        caster_source = _source_kills(call, "caster_kills")
        target_source = _source_kills(call, "target_kills")
        start = self._start(time_ms)
        caster_kills, target_kills, target_deaths = [], [], []
        if start is not None:
            low = start["time_ms"]
            caster_kills = [r["event_row_ordinal"] for r in self._deaths_by_killer.get(caster, ())
                            if low <= r["time_ms"] <= time_ms and r["word0"] != r["word1"]]
            target_kills = [r["event_row_ordinal"] for r in self._deaths_by_killer.get(target, ())
                            if low <= r["time_ms"] <= time_ms and r["word0"] != r["word1"]]
            target_deaths = [r["event_row_ordinal"] for r in self._deaths_by_victim.get(target, ())
                             if low <= r["time_ms"] <= time_ms]
        return {
            "caster_kill_rows": caster_kills,
            "target_kill_rows": target_kills,
            "caster_kills_agree": len(caster_kills) == caster_source,
            "target_kills_agree": len(target_kills) == target_source,
            "target_death_rows": target_deaths,
            "ultimate_rows": self._ultimate_rows(caster, time_ms - ULTIMATE_LAG_MS, time_ms),
            "shifted_ultimate_rows": self._ultimate_rows(
                caster, time_ms + SHIFT_MS - ULTIMATE_LAG_MS, time_ms + SHIFT_MS),
        }

    def _temporary_ultimates(self, actor, time_ms):
        start = self._start(time_ms)
        if start is None:
            return []
        return [r for r in self._ultimates_by_actor.get(actor, ())
                if start["time_ms"] <= r["time_ms"] <= time_ms
                and time_ms - r["time_ms"] <= TEMP_ULTIMATE_WINDOW_MS]

    def temporary(self, call):
        time_ms = _call_time(call)
        target = _character(call, "target")
        start = self._start(time_ms)
        eligible = self._temporary_ultimates(target, time_ms)
        times = {r["time_ms"] for r in eligible}
        death_rows = [r["event_row_ordinal"] for r in self._deaths_by_victim.get(target, ())
                      if abs(r["time_ms"] - time_ms) <= TEMP_DEATH_WINDOW_MS]
        others, outside = [], []
        if start is not None:
            others = [r["event_row_ordinal"] for r in self._ultimates
                      if r["word0"] != target and start["time_ms"] <= r["time_ms"] <= time_ms
                      and time_ms - r["time_ms"] <= TEMP_ULTIMATE_WINDOW_MS]
        for r in self._ultimates_by_actor.get(target, ()):
            if 0 <= time_ms - r["time_ms"] <= TEMP_ULTIMATE_WINDOW_MS:
                row_start = self._start(r["time_ms"])
                same = (start is not None and row_start is not None
                        and row_start["event_row_ordinal"] == start["event_row_ordinal"])
                if not same:
                    outside.append(r["event_row_ordinal"])
        return {
            "ultimate_rows": [r["event_row_ordinal"] for r in eligible],
            "ultimate_time_ms": next(iter(times)) if len(times) == 1 else None,
            "death_rows": death_rows,
            "shifted_ultimate_rows": [r["event_row_ordinal"]
                                      for r in self._temporary_ultimates(target, time_ms + SHIFT_MS)],
            "shifted_death_rows": [r["event_row_ordinal"] for r in self._deaths_by_victim.get(target, ())
                                   if abs(r["time_ms"] - (time_ms + SHIFT_MS)) <= TEMP_DEATH_WINDOW_MS],
            "other_actor_ultimate_rows": others,
            "out_of_round_ultimate_rows": outside,
        }
