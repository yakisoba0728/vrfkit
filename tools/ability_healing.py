"""Reconcile the reported HealingDone target increments with observed heals.

Require the complete prior controller, character, owner chain and slot
evidence for each call. The prefix comparison measures consistency, not a
cast ID on the wire. Always retain calls that could not be attributed.
"""
from __future__ import annotations

from collections import defaultdict

from ability_totals import Contribution, Prefix
from health_calls import HEAL
from wire_bits import WireError

HEALING = (9, "/Game/UI/InGame/CombatReport/AbilityEffects_Strings.AbilityEffects_Strings", "HealingDone")


def _key(item, player):
    return (item["source_character_net_guid"], item["source_player_state_net_guid"],
            item["round"], item["slot"], player)


def _contribution(row):
    return Contribution(row["first_row_ordinal"], row["last_row_ordinal"], row["time_ms"], row["packet_id"],
                        row["amount"])


class Healing:
    def __init__(self, rounds, loadout):
        self.rounds, self.loadout = rounds, loadout
        self.heals = []
        self.bound = defaultdict(list)
        self.counters = {}
        self.started = False

    def offer(self, call, link):
        i = call["first_row_ordinal"]
        if (self.started or call["status"] != "decoded" or call["function"] != HEAL
                or i != link["first_row_ordinal"]):
            raise WireError("heal_pair")
        sender, recipient = link["sender"], link["recipient"]
        controller, origin = link["controller"], link["origin"]
        params = call["parameters"]
        actor = params.get("EventInstigatorPawn")
        if (sender and sender["character_net_guid"] != actor
                or recipient and recipient["character_net_guid"] != call["actor_net_guid"]
                or controller and controller["controller_net_guid"] != params.get("EventInstigator")
                or origin and origin["character_net_guid"] != actor):
            raise WireError("heal_reference")
        start = self.rounds.at(call["time_ms"])
        slot = self.loadout.find(actor, origin["ability_net_guid"], call, i) if origin else None
        required = (("origin", origin), ("sender", sender), ("controller", controller),
                    ("recipient", recipient), ("round", start), ("inventory", slot))
        record = {k: call[k] for k in ("first_row_ordinal", "last_row_ordinal", "time_ms", "packet_id")}
        record.update(amount=params["HealTaken"], source_character_net_guid=actor,
                      recipient_net_guid=call["actor_net_guid"], inventory=slot, slot=slot and slot["slot"],
                      source_player_state_net_guid=sender and sender["player_state_net_guid"],
                      target_player_state_net_guid=recipient and recipient["player_state_net_guid"],
                      round=start and start["round"], round_event_ordinal=start and start["event_row_ordinal"],
                      basis=next(("no_" + name for name, evidence in required if evidence is None), "bound"),
                      counter=None)
        self.heals.append(record)
        if record["basis"] == "bound":
            self.bound[_key(record, record["target_player_state_net_guid"])].append(record)

    def compare(self, change, *, valid=True):
        self.started = True
        if (change["statistic"], change["string_table"], change["localized_stat"]) != HEALING:
            return
        for target in change["targets"]:
            target["heal_prefix"] = self._target(change, target, valid)

    def _target(self, change, target, valid):
        if not valid:
            return {"result": "rejected_input"}
        if not change["source_character_net_guid"] or not change["source_player_state_net_guid"]:
            return {"result": "no_caster"}
        if not target["ambiguous"] and target["previous_value"] == target["value"]:
            return {"result": "unchanged"}

        key = _key(change, target["player_state_net_guid"])
        rows = self.bound.get(key, ())
        if key not in self.counters:
            self.counters[key] = Prefix(_contribution(x) for x in rows)
        counter = self.counters[key]
        i = target["value_row_ordinal"]
        if not change["first_row_ordinal"] <= i < change["parent_row_ordinal"]:
            counter.broken = True
            return {"result": "inherited_value"}

        start = counter.consumed
        mark = {k: change[k] for k in ("time_ms", "packet_id", "first_seen_ms")}
        result = counter.compare({**mark, **target})
        for row in rows[start:counter.consumed]:
            row["counter"] = {"cast_index": change["cast_index"], "effect_index": change["effect_index"],
                              "target_index": target["target_index"], "value_row_ordinal": i}
        return result
