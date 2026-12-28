"""Ownership evidence for stops on a different effect manager.

One projectile's loop stops on its instigator. Two smoke cooldown effects
stop on a later instance of the source class. Require an explicit chain
through the same ability and character. Neither case closes an effect.
"""
from __future__ import annotations

from collections import defaultdict

from continuous_effects import PLAY, STOP
from effect_links import REFERENCES, actor_ref, witness
from inventory_slots import BUILDS
from reload_evidence import ORDER, _prior
from wire_bits import WireError


def _profile(agent, slot, source, item, effect):
    prefix = "/Game/Characters/" + agent + "/"
    root = prefix + "S0/Ability_" + slot + "/"
    player = agent + "_PC"
    return (root + effect, root + source + "." + source + "_C", root + item + "." + item + "_C",
            prefix + player + "." + player + "_C")


HAWK = "FXC_Guide_ProjectileLoop_InstigatorOnly"
PROFILES = {
    effect + "_C": _profile(agent, slot, source, item, effect) for agent, slot, source, item, effect in (
        ("Guide", "E", "Projectile_Guide_E_HawkFlash", "Ability_Guide_E_HawkFlash", HAWK),
        ("Pandemic", "E", "GameObject_Pandemic_E_SmokeScreenManager", "Ability_Pandemic_E_SmokeScreen",
         "FXC_Pandemic_E_SmokeScreen_CooldownParticles"),
        ("Pandemic", "4", "Projectile_Pandemic_4_SmokeGrenade", "Ability_Pandemic_4_SmokeGrenade",
         "FXC_Pandemic_4_Smoke_CooldownParticles"),
    )
}


class Origins:
    """Reuse equipment ownership. Record the instigator in a separate history."""
    def __init__(self, gear, classes):
        self.gear = gear
        self.decoder = gear.decoder
        self.tracked = {a for a, v in self.decoder.actors.opens.items() if v["class_path"] in classes}
        gear.items.update(self.tracked)
        self.instigator = defaultdict(list)

    def relevant(self, row):
        return row["actor_net_guid"] in self.tracked and row["field_name"] in REFERENCES

    def observe(self, i, row):
        if row["field_name"] == "Owner":
            return self.gear.observe(i, row)
        actor = row["actor_net_guid"]
        opened = self.decoder.actors.on_channel(row)
        try:
            if (not opened or actor & 1 or self.decoder.build not in BUILDS
                    or opened["class_path"] != row["group_path"]):
                raise WireError("source_actor")
            value, status = actor_ref(row, self.decoder.declared), "decoded"
        except WireError as error:
            value, status = None, str(error)
        record = {**witness(row, i, value), "status": status}
        self.instigator[actor].append(record)
        return record

    def at(self, actor, at, path):
        opened = self.decoder.actors.at(actor, at)
        if not opened or opened["class_path"] != path:
            return None
        owner = _prior(self.gear.owner.get(actor, ()), at)
        instigator = _prior(self.instigator.get(actor, ()), at)
        if not owner or not instigator:
            return None
        return owner["value"], instigator["value"], [ORDER(owner), ORDER(instigator)]


class Projectiles:
    def __init__(self, gear, extra_sources=()):
        sources = {path for profile in PROFILES.values() for path in profile[1:3]}
        self.origins = Origins(gear, sources.union(extra_sources))
        self.actors = gear.decoder.actors

    def match(self, link, timeline):
        stop = link["observation"]
        if (link["basis"] != "different_manager" or stop["function"] != STOP
                or stop["checkpoint_index"] is not None):
            return None
        play, = timeline.starts[stop["effect_id"]]
        if play["function"] != PLAY or play["container_path"] not in PROFILES:
            return None
        package, source, ability, character = PROFILES[play["container_path"]]
        if play["container_package"] != package:
            return None
        x, y = play["target_net_guid"], stop["target_net_guid"]
        before = {**play, "physical_row_ordinal": play["first_row_ordinal"]}
        after = {**stop, "physical_row_ordinal": stop["first_row_ordinal"]}
        origin = self.origins.at(x, before, source)
        close = self.actors.closes.get(x)
        if not origin or not close or x == y:
            return None
        item, who, rows = origin
        onset = self.origins.at(item, before, ability)
        end = self.origins.at(item, after, ability)
        if not onset or not end or onset[:2] != (who, who) or end[:2] != (who, who):
            return None
        for at in (before, after):
            actor = self.actors.at(who, at)
            if not actor or actor["class_path"] != character:
                return None
        held = _prior(self.origins.gear.held.get(who, ()), before)
        equip = ORDER(held) if held and held["value"] == item else None
        if play["container_path"] == HAWK + "_C":
            if (who != y or play["context_net_guid"] != who or equip is None
                    or close["time_ms"] != after["time_ms"] or close["packet_id"] <= after["packet_id"]):
                return None
            kind, next_rows = "instigator_stop", None
        else:
            successor = self.origins.at(y, after, source)
            if not successor or successor[:2] != (item, who) or play["context_net_guid"] is not None:
                return None
            opened = self.actors.opens[y]
            if close["time_ms"] >= opened["time_ms"] or close["packet_id"] >= opened["packet_id"]:
                return None
            kind, next_rows = "successive_sources", successor[2]
        return {"kind": kind, "play_row_ordinal": ORDER(before), "play_actor_net_guid": x,
                "play_close_actor_ordinal": ORDER(close), "character_net_guid": who, "ability_net_guid": item,
                "play_equipment_row_ordinal": equip, "ability_at_play": onset[2], "ability_at_stop": end[2],
                "source_at_play": rows, "source_at_stop": next_rows}
