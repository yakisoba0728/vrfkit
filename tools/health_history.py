"""Compare successive serialized section balances, including repeated calls.

A section is scoped to one actor and handler. Absence of a registration does
not erase its reference. An explicit zero has no identity to carry forward.
Disagreements are measurements, never an invitation to change a reported life.
"""
from __future__ import annotations

from collections import Counter, defaultdict

from damage_arrays import LIFE
from health_calls import BY_SECTION, CHANGE, DECAY

AT = ("first_row_ordinal", "last_row_ordinal", "time_ms", "packet_id", "channel_index",
      "actor_net_guid", "object_net_guid", "function")


def _before(previous, item):
    return (previous["last_row_ordinal"] < item["first_row_ordinal"]
            and previous["packet_id"] <= item["packet_id"] and previous["time_ms"] <= item["time_ms"]
            and previous["channel_index"] == item["channel_index"])


def _point(row):
    return {k: row[k] for k in (*AT, "element_index", "life_result", "event_index", "respawn_number")}


def _compare(record, prior, element):
    """Hold both sign hypotheses and an older observation as a control."""
    if prior and not _before(prior[-1], record):
        prior.clear()
    prev = prior[-1] if prior else None
    older = prior[-2] if len(prior) > 1 else None
    life, delta = element["LifeResult"], element["DeltaLife"]
    change = -delta if record["function"] in (CHANGE, DECAY) else delta
    record.update(
        life_result=life, delta_life=delta, alive_after_change=element["bAliveAfterChange"],
        change_for_comparison=change, previous=prev,
        residual=prev["life_result"] + change - life if prev else None,
        opposite_residual=prev["life_result"] - change - life if prev else None,
        prior_to_previous=older,
        prior_to_previous_residual=older["life_result"] + change - life if older else None,
    )
    prior[:] = [*prior[-1:], _point(record)]


class _Sweep:
    """Distinct leading sections in successive calls with the same section set."""
    def __init__(self, call, elements):
        self.first = self.last = call
        self.rows, self.leaders, self.indices = [], [], []
        self.initial = {e["ChangedComponent"]: e["LifeResult"] for e in elements}
        self.changed = set()
        self.add(call, elements)

    def continues(self, call, elements):
        return (_before(self.last, call) and self.last["time_ms"] == call["time_ms"]
                and self.last["object_net_guid"] == call["object_net_guid"]
                and self.last["parameters"]["RespawnNumber"] == call["parameters"]["RespawnNumber"]
                and self.indices[-1] + 1 == call["parameters"]["LifeChangeEventIndex"]
                and self.initial.keys() == {e["ChangedComponent"] for e in elements}
                and elements[0]["ChangedComponent"] not in self.leaders)

    def add(self, call, elements):
        self.rows.append(call["first_row_ordinal"])
        self.leaders.append(elements[0]["ChangedComponent"])
        self.indices.append(call["parameters"]["LifeChangeEventIndex"])
        for e in elements:
            if self.initial[e["ChangedComponent"]] != e["LifeResult"]:
                self.changed.add(e["ChangedComponent"])
        self.last = call

    def describe(self):
        return {**{k: self.first[k] for k in ("time_ms", "actor_net_guid", "object_net_guid")},
                "respawn_number": self.first["parameters"]["RespawnNumber"],
                "first_row_ordinals": self.rows, "event_indices": self.indices,
                "leading_sections": self.leaders, "complete": len(self.leaders) == len(self.initial),
                "same_balances": not self.changed, "changed_sections": sorted(self.changed)}


class Sections:
    def __init__(self, registry):
        self.registry = registry
        self.previous = defaultdict(dict)
        self.current = {}
        self.groups = []

    def _track(self, call, elements, counts):
        actor = call["actor_net_guid"]
        previous = self.current.pop(actor, None)
        if call["function"] != CHANGE or not counts or 0 in counts or max(counts.values()) > 1:
            return
        if previous and previous.continues(call, elements):
            previous.add(call, elements)
            if len(previous.rows) == 2:
                self.groups.append(previous)
        else:
            previous = _Sweep(call, elements)
        self.current[actor] = previous

    def observe(self, call):
        actor = call["actor_net_guid"]
        if call["status"] != "decoded":
            self.current.pop(actor, None)
            self.previous.pop(actor, None)
            return []
        params = call["parameters"]
        elements = params.get(LIFE, params.get(BY_SECTION, ()))
        counts = Counter(item["ChangedComponent"] for item in elements)
        self._track(call, elements, counts)
        by_section = self.previous[actor]
        life = params.get("RespawnNumber" if call["function"] == CHANGE else "VictimRespawnNumber")
        observations = []
        for index, element in enumerate(elements):
            ref = element["ChangedComponent"]
            path, outer = self.registry.get(ref, (None, None)) if ref else (None, None)
            key = call["object_net_guid"], ref
            repeated = counts[ref] > 1
            if repeated:
                by_section.pop(key, None)
            prior = by_section.setdefault(key, []) if ref and not repeated else []
            record = {**{k: call[k] for k in AT}, "element_index": index, "section_net_guid": ref,
                      "section_path": path, "section_outer_net_guid": outer, "repeated_reference": repeated,
                      "event_index": params.get("LifeChangeEventIndex"), "respawn_number": life}
            _compare(record, prior, element)
            observations.append(record)
        return observations

    def sweeps(self):
        for group in sorted(self.groups, key=lambda s: s.rows[0]):
            yield group.describe()
