"""Ordered quick communication requests. Keep unpaired pings and pulses.

A halo update may have neither neighbor. Same-time traffic from another
character or a nonconsecutive packet is never evidence of a link.
"""
from __future__ import annotations

import communication_calls as calls
from effect_updates import UPDATE
from location_effects import PLAY

PINGS = "/Game/UI/InGame/QuickComms/Pings/"
CHAT = "Gameplay.PlayPingChatMsg"
PULSE = "Gameplay.NonVerbalComm"
CONTEXT = "FXC.EffectContext"


def _entry(rows, event, context):
    i, first = rows[0]
    return {"first_row_ordinal": i, "last_row_ordinal": rows[-1][0], "function": event["function"],
            "time_ms": first["time_ms"], "packet_id": first["packet_id"], "context_net_guid": context}


def _adjacent(left, right):
    return (left and right and left["last_row_ordinal"] + 1 == right["first_row_ordinal"]
            and left["packet_id"] + 1 == right["packet_id"] and left["time_ms"] == right["time_ms"]
            and left["context_net_guid"] == right["context_net_guid"])


def _ordinal(entry):
    return entry["first_row_ordinal"] if entry else None


class Signals:
    def __init__(self):
        self.haloes = {}
        self.before = {}
        self.after = {}

    def call(self, rows, event):
        item = _entry(rows, event, event["character_net_guid"])
        if event["function"] == calls.HALO:
            self.haloes[_ordinal(item)] = {**item, "action": event["action"]}
        elif event["function"] == calls.TEAM:
            self.before[item["last_row_ordinal"]] = {**item, "event_name": event["event_name"]}

    def location(self, rows, event):
        if event["function"] != PLAY or not event["container_package"].startswith(PINGS):
            return
        item = _entry(rows, event, event["objects"].get(CONTEXT))
        self.before[item["last_row_ordinal"]] = {
            **item, "effect_id": event["effect_id"], "container_path": event["container_path"],
            "position": event["position"], "play_ping_chat_msg": event["floats"].get(CHAT),
        }

    def update(self, rows, event):
        if event["function"] != UPDATE or tuple(event["floats"]) != (PULSE,):
            return
        item = _entry(rows, event, event["target_net_guid"])
        self.after[_ordinal(item)] = {**item, "effect_id": event["effect_id"], "value": event["floats"][PULSE]}

    def links(self):
        for i, halo in self.haloes.items():
            before = self.before.get(i - 1)
            after = self.after.get(halo["last_row_ordinal"] + 1)
            yield {**halo, "preceding": before if _adjacent(before, halo) else None,
                   "following": after if _adjacent(halo, after) else None}

    def pings(self):
        for end, entry in self.before.items():
            if entry["function"] == PLAY:
                halo = self.haloes.get(end + 1)
                yield {**entry, "halo_row_ordinal": _ordinal(halo) if _adjacent(entry, halo) else None}

    def unmatched(self):
        for i, entry in self.after.items():
            if not _adjacent(self.haloes.get(i - 1), entry):
                yield entry
