"""Main-stream evidence for carried items and their effect commands.

Ownership is observable even when nobody equips the item. Keep the two
histories separate. A stop on another manager remains a different-manager
observation, including when the same weapon can be identified at both ends.
"""
from __future__ import annotations

from collections import defaultdict

from continuous_effects import PLAY, STOP
from reload_evidence import Equipment, ORDER, _prior

BOMB = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C"
GUNS = "/Game/Equippables/Guns/"
MELEE = "/Game/Equippables/Melee/"
HALO = "Gameplay.HasBomb"


class Custody:
    def __init__(self, decoder):
        self.gear = Equipment(decoder)
        self.actors = decoder.actors
        self.bombs = {i for i, row in self.actors.opens.items() if row["class_path"] == BOMB}
        self.gear.items.update(self.bombs)
        self.gear.items.update(i for i, row in self.actors.opens.items()
                               if (row["class_path"] or "").startswith((GUNS, MELEE)))
        self.haloes = defaultdict(list)

    def observe(self, i, row):
        return self.gear.observe(i, row)

    def _character(self, who, at):
        if not who or who & 1:
            return False
        actor = self.actors.at(who, at)
        return bool(actor and actor["class_path"].endswith("_PC_C"))

    def _endpoint(self, command, item, role):
        at = {**command, "physical_row_ordinal": command["first_row_ordinal"]}
        who = command["target_net_guid"]
        if not self._character(who, at) or not self.actors.at(item, at):
            return None
        owner = _prior(self.gear.owner.get(item, ()), at)
        if not owner or owner["value"] != who:
            return None
        held = _prior(self.gear.held.get(who, ()), at)
        return {role + "_owner_row_ordinal": ORDER(owner),
                role + "_equipment_row_ordinal": ORDER(held) if held and held["value"] == item else None}

    def transfer(self, link, timeline):
        """Look for the same weapon under a later owner. Never relabel the stop."""
        stop = link["observation"]
        if (link["basis"] != "different_manager" or stop["function"] != STOP
                or stop["checkpoint_index"] is not None):
            return None
        play, = timeline.starts[stop["effect_id"]]
        if (play["function"] != PLAY or play["target_net_guid"] == stop["target_net_guid"]
                or "inspect" not in play["container_path"].lower()):
            return None
        context = play["context_net_guid"]
        label, item = self.gear.decoder.registry.get(context, (None, None))
        if not context or context & 1 or not item or item & 1:
            return None
        opened = self.actors.at(item, play)
        if not opened:
            return None
        weapon = opened["class_path"]
        gun = label == "IdleState" and weapon.startswith(GUNS)
        melee = (label == "FirstAttackIdle" and weapon.startswith(MELEE)
                 and play["container_path"].startswith("FXC_Melee_"))
        if not (gun or melee):
            return None
        before = self._endpoint(play, item, "play")
        after = self._endpoint(stop, item, "stop")
        if not before or not after or after["stop_owner_row_ordinal"] <= play["last_row_ordinal"]:
            return None
        return {**before, **after, "item_net_guid": item, "item_class": opened["class_path"],
                "context_net_guid": context, "play_row_ordinal": play["first_row_ordinal"],
                "play_character_net_guid": play["target_net_guid"], "play_container": play["container_path"]}

    def halo(self, index, time_ms, event):
        if HALO in event["floats"]:
            self.haloes[time_ms, event["target_net_guid"], event["floats"][HALO]].append(index)

    def _change(self, item, kind, current, prior=None, close=None):
        at = close if close else current
        who = (prior if kind == "released" else current)["value"]
        key = at["time_ms"], who, 2 if kind == "acquired" else 1
        return {"time_ms": at["time_ms"], "kind": kind, "character_net_guid": who, "item_net_guid": item,
                "owner_row_ordinal": ORDER(current), "prior_owner_row_ordinal": ORDER(prior) if prior else None,
                "close_actor_row_ordinal": ORDER(close) if close else None,
                "halo_rows": self.haloes.get(key, [])}

    def changes(self):
        """Group by bomb. A close has an actor ordinal, never a new owner write."""
        for item in sorted(self.bombs):
            prev = None
            for write in self.gear.owner.get(item, ()):
                if write["value"] is None:
                    prev = None
                    continue
                if prev and (prev["time_ms"] > write["time_ms"] or prev["packet_id"] > write["packet_id"]):
                    prev = None
                if not prev or prev["value"] != write["value"]:
                    if prev and self._character(prev["value"], prev):
                        yield self._change(item, "released", write, prev)
                    if self._character(write["value"], write):
                        yield self._change(item, "acquired", write, prev)
                prev = write
            close = self.actors.closes.get(item)
            if (close and prev and self.actors.at(item, close) and self._character(prev["value"], prev)
                    and prev["packet_id"] <= close["packet_id"] and prev["time_ms"] <= close["time_ms"]):
                yield self._change(item, "closed", prev, close=close)

    def unmatched(self, matched=None):
        if matched is None:
            matched = {i for change in self.changes() for i in change["halo_rows"]}
        for (time, who, value), rows in self.haloes.items():
            if not matched.intersection(rows):
                yield {"time_ms": time, "character_net_guid": who, "halo_value": value, "halo_rows": rows}
