"""Attribute a controlled pawn without treating it as the player's body.

The pawn, the source character and its PlayerState share an Owner. Require
the pawn's separate PlayerState and Instigator as well as the character's
reciprocal SpawnedCharacter link. None of these writes implies a duration.
"""
from __future__ import annotations

from collections import defaultdict

from effect_links import actor_ref, witness
from inventory_slots import BUILDS, reference
from player_identity import PLAYER_STATE_GROUPS
from reload_evidence import ORDER, _prior
from wire_bits import WireError, check_typed_column, same_coordinates

ROOT = "/Game/Characters/"
PAWNS = {
    ROOT + f"{agent}/S0/Ability_{slot}/{name}.{name}_C": ROOT + f"{agent}/{agent}_PC.{agent}_PC_C"
    for agent, slot, name in (
        ("Hunter", "E/Drone", "Pawn_Hunter_E_Drone"),
        ("Guide", "Q", "Pawn_Guide_Q_PossessableScout"),
        ("Gumshoe", "Q", "Pawn_Gumshoe_Q_PossessableCamera"),
        ("Gumshoe", "E", "Pawn_Gumshoe_E_PossessableCamera"),
        ("Cashew", "4", "Pawn_Cashew_4_Spider_LockOn"),
        ("AggroBot", "X", "Pawn_Aggrobot_RollyPolly"),
    )
}
# Both forms replicate PlayerState like a character. SpawnedCharacter
# still points at the separate body named by their Instigator.
PAWNS.update({
    ROOT + "Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C": ROOT + "Smonk/Smonk_PC.Smonk_PC_C",
    ROOT + "Rift/S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C":
        ROOT + "Rift/Rift_PC.Rift_PC_C",
})
OWNERS = set(PAWNS.values()).union(PLAYER_STATE_GROUPS)
STATE = "PlayerState", 3964024390


def relevant(row):
    g, k = row["group_path"], row["field_name"]
    if g in PAWNS:
        return k in ("PlayerState", "Instigator", "Owner")
    return g in OWNERS and k == "Owner"


class Possession:
    def __init__(self, roster):
        self.roster = roster
        self.history = defaultdict(list)
        self.markers = []

    def _value(self, row):
        actor, key = row["actor_net_guid"], row["field_name"]
        opened = self.roster.actors.at(actor, row)
        if (self.roster.build not in BUILDS or not opened or actor & 1 or not relevant(row)
                or not same_coordinates(row, row)
                or row["group_path"] != opened["class_path"] or row["channel_index"] != opened["channel_index"]):
            raise WireError("pawn_actor")
        check_typed_column(row, "value_i64", "pawn_reference")
        if key == "PlayerState":
            decl = self.roster.declared.get(row["group_path"], {})
            if (decl.get(14) != STATE or row["handle"] != 14 or row["object_net_guid"] is not None
                    or row["compatible_checksum"] != STATE[1]):
                raise WireError("pawn_state")
            guid = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
        else:
            guid = actor_ref(row, self.roster.declared)
        if guid & 1:
            raise WireError("pawn_reference")
        return guid

    def observe(self, i, row):
        try:
            value, status = self._value(row), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        entry = {**witness(row, i, value), "status": status}
        key = row["field_name"]
        self.history[row["actor_net_guid"], key].append(entry)
        if key == "PlayerState":
            self.markers.append(entry)
        return entry

    def resolve(self, pawn, row, i):
        opened = self.roster.actors.at(pawn, row)
        if not opened or opened["class_path"] not in PAWNS:
            return None
        at = {**row, "physical_row_ordinal": i}

        def prior(actor, key):
            return _prior(self.history.get((actor, key), ()), at)

        instigator = prior(pawn, "Instigator")
        state = prior(pawn, "PlayerState")
        if not instigator or not state or not state["value"]:
            return None
        who = instigator["value"]
        character = self.roster.actors.at(who, row)
        if not character or character["class_path"] != PAWNS[opened["class_path"]]:
            return None
        link = self.roster.body(who, row, i)
        if not link or link["player_state_net_guid"] != state["value"]:
            return None
        owner, body, player = (prior(a, "Owner") for a in (pawn, who, state["value"]))
        if (not owner or not owner["value"] or not body or not player
                or body["value"] != owner["value"] or player["value"] != owner["value"]):
            return None
        return {"pawn_net_guid": pawn, "pawn_class": opened["class_path"],
                "pawn_open_ordinal": opened["physical_row_ordinal"], "source_body": link,
                "pawn_player_state_row_ordinal": ORDER(state), "instigator_row_ordinal": ORDER(instigator),
                "shared_owner_net_guid": owner["value"], "pawn_owner_row_ordinal": ORDER(owner),
                "body_owner_row_ordinal": ORDER(body), "state_owner_row_ordinal": ORDER(player)}

    def registrations(self):
        for write in self.markers:
            pawn, i = write["actor_net_guid"], ORDER(write)
            yield {"pawn_net_guid": pawn, "player_state_row_ordinal": i,
                   "evidence": self.resolve(pawn, write, i + 1)}
