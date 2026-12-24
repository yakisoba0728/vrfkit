"""Corroborate sender, controller and ability independently of life amounts.

A Phoenix wall manager can outlive the projectile in its Owner field.
All reference writes must be valid during their writer's lifetime. Only the
intermediate projectile may already have closed by the time of a heal.
"""
from __future__ import annotations

from collections import defaultdict

from damage_calls import check_column
from effect_links import actor_ref, witness
from health_calls import HEAL, DECAY
from hold_interactions import SPAWN, TIME, transform_time
from inventory_slots import BUILDS
from reload_evidence import ORDER, _prior
from wire_bits import WireError

BODY = ("PlayerState", SPAWN)


def _path(agent, asset):
    return f"/Game/Characters/{agent}/S0/Ability_{asset}.{asset.rsplit('/', 1)[-1]}_C"


def _hero(agent):
    return f"/Game/Characters/{agent}/{agent}_PC.{agent}_PC_C"


def _profiles():
    # The first asset is the transmitted causer. Each additional asset is
    # the preceding object's Owner. The last one points at the character.
    iris = "4/Ability_Iris_Thumper"
    orb = "4/Production/Ability_Phoenix_4_Molotov_Production"
    for agent, *assets in (
        ("Vampire", "Q/Ability_Vampire_Q_Heal"),
        ("Vampire", "X/Ability_Vampire_X_Frenzy"),
        ("Smonk", "4/ReactiveArmor/Ability_Smonk_BFArmor_Reactive"),
        ("Thorne", "Q/Ability_Thorne_Q_Heal_Production_New"),
        ("Pine", "X/Ability_Pine_X_SelfBuffVers_Engineering"),
        ("Iris", iris),
        ("Iris", "4/GameObject_Thumper_Heal", iris),
        ("Guide", "4/GameObject_Guide_4_Heal_AOE", "4/Ability_Guide_4_Heal"),
        ("Phoenix", orb),
        ("Phoenix", "4/Production/NewMolotov/Patch_Phoenix_MolotovFire", orb),
        ("Phoenix", "Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production",
         "Q/Production/Projectile_Phoenix_Q_FlameWall_ThroughWall", "Q/Production/Ability_Phoenix_Q_FireballWall_Production"),
    ):
        chain = tuple(_path(agent, asset) for asset in assets)
        yield chain[0], (_hero(agent), chain)


PROFILES = dict(_profiles())
CLASSES = {path for _, chain in PROFILES.values() for path in chain}
CHARACTERS = {path for path, _ in PROFILES.values()}
PROJECTILE = _path("Phoenix", "Q/Production/Projectile_Phoenix_Q_FlameWall_ThroughWall")
UTILITY = {_path("Pine", "E/Pawn_Pine_E_RadEater"), _path("AggroBot", "Q/Pawn_Aggrobot_SeekerNade")}


def _match_clock(clocks, calls, call):
    if len(clocks) == 1:
        row = clocks[0]
        if row["value"] is not None and row["channel_index"] == call["channel_index"]:
            return "unique", row
    if len(clocks) not in (2, 3) or len(calls) != len(clocks) or call["function"] not in (HEAL, DECAY):
        return None, None
    # Several calls and transform writes can have the same integer time.
    # Require the complete sequence to alternate in both field and packet
    # order. A single malformed member leaves the whole tick unresolved.
    before, found = None, None
    for item, row in zip(calls, clocks):
        if (item["status"] != "decoded" or item["function"] != call["function"] or row["value"] is None
                or item["channel_index"] != row["channel_index"] or item["last_row_ordinal"] >= ORDER(row)
                or item["packet_id"] >= row["packet_id"]):
            return None, None
        if before and (ORDER(before) >= item["first_row_ordinal"] or before["packet_id"] >= item["packet_id"]
                       or before["value"] >= row["value"]):
            return None, None
        if item["first_row_ordinal"] == call["first_row_ordinal"]:
            found = row
        before = row
    return ("alternating", found) if found else (None, None)


class Sources:
    def __init__(self, roster, calls=()):
        self.roster, self.actors = roster, roster.actors
        self.paths = {a: x["class_path"] for a, x in self.actors.opens.items() if x["class_path"] and not a & 1}
        self.characters = {a for a, path in self.paths.items() if path.endswith("_PC_C")}
        self.timed = self.characters | {a for a, path in self.paths.items() if path in UTILITY}
        self.items = {a for a, path in self.paths.items() if path in CLASSES}
        self.owners = {a for a, path in self.paths.items() if path in CHARACTERS} | self.items | roster.states
        self.history, self.times = defaultdict(list), defaultdict(list)
        self.calls = defaultdict(list)
        for call in calls:
            self.calls[call["actor_net_guid"], call["time_ms"]].append(call)

    def relevant(self, row):
        a, field = row["actor_net_guid"], row["field_name"]
        if field == TIME:
            return a in self.timed
        if field == "PlayerState":
            return a in self.characters
        if field == SPAWN:
            return a in self.roster.states
        if field == "Owner":
            return a in self.owners
        return field == "Instigator" and a in self.items

    def _value(self, row):
        a, key = row["actor_net_guid"], row["field_name"]
        opened = self.actors.at(a, row)
        if (self.roster.build not in BUILDS or not opened or a & 1 or not self.relevant(row)
                or opened["channel_index"] != row["channel_index"] or opened["class_path"] != row["group_path"]):
            raise WireError("health_evidence_actor")
        if key == TIME:
            check_column(row, "value_f64")
            return transform_time(row, self.roster.declared, self.paths)
        check_column(row, "value_i64")
        guid = actor_ref(row, self.roster.declared)
        if guid & 1:
            raise WireError("health_evidence_reference")
        return guid

    def observe(self, i, row):
        a, key = row["actor_net_guid"], row["field_name"]
        if key in BODY:
            return self.roster.observe(i, row)
        try:
            value, status = self._value(row), "decoded"
        except WireError as error:
            value, status = None, str(error)
        record = dict(witness(row, i, value), status=status)
        if key == TIME:
            self.times[a, row["time_ms"]].append(
                {"physical_row_ordinal": record["physical_row_ordinal"], "packet_id": record["packet_id"],
                 "channel_index": record["channel_index"], "value": record["value"]})
        else:
            self.history[a, key].append(
                {"physical_row_ordinal": record["physical_row_ordinal"], "time_ms": record["time_ms"],
                 "packet_id": record["packet_id"], "value": record["value"]})
        return record

    def _prior(self, actor, at, key="Owner"):
        return _prior(self.history.get((actor, key), ()), at)

    def _controller(self, actor, body, at):
        if not actor or not body:
            return None
        owner = self._prior(body["character_net_guid"], at)
        state = self._prior(body["player_state_net_guid"], at)
        if not owner or not state or actor != owner["value"] or actor != state["value"]:
            return None
        return {"controller_net_guid": actor, "body_owner_row_ordinal": ORDER(owner),
                "state_owner_row_ordinal": ORDER(state)}

    def _origin(self, actor, who, at):
        profile = PROFILES.get(self.paths.get(actor))
        character = self.actors.at(who, at)
        if not profile or not character or character["class_path"] != profile[0]:
            return None
        steps = []
        for path in profile[1]:
            if self.paths.get(actor) != path:
                return None
            owner, instigator = self._prior(actor, at), self._prior(actor, at, "Instigator")
            if not owner or not instigator or instigator["value"] != who:
                return None
            closed = None
            if not self.actors.at(actor, at):
                close = self.actors.closes.get(actor)
                if (path != PROJECTILE or not close or close["time_ms"] > at["time_ms"]
                        or close["packet_id"] > at["packet_id"]):
                    return None
                closed = ORDER(close)
            steps.append({"actor_net_guid": actor, "class_path": path,
                          "opened_actor_ordinal": ORDER(self.actors.opens[actor]), "prior_close_actor_ordinal": closed,
                          "owner_net_guid": owner["value"], "owner_row_ordinal": ORDER(owner),
                          "instigator_row_ordinal": ORDER(instigator)})
            actor = owner["value"]
        if actor == who:
            return {"character_net_guid": who, "ability_net_guid": steps[-1]["actor_net_guid"], "steps": steps}
        return None

    def describe(self, call):
        a, i = call["actor_net_guid"], call["first_row_ordinal"]
        at = dict(call, physical_row_ordinal=i)
        values = call["parameters"]
        who = values.get("EventInstigatorPawn")
        cause = values.get("HealCauser", values.get("DecayCauser"))
        sender = self.roster.body(who, at, i) if who else None
        key = a, call["time_ms"]
        clocks = self.times.get(key, ())
        basis, clock = _match_clock(clocks, self.calls.get(key, ()), call)
        return {"first_row_ordinal": i, "recipient": self.roster.body(a, at, i), "sender": sender,
                "controller": self._controller(values.get("EventInstigator"), sender, at),
                "origin": self._origin(cause, who, at), "clock_rows": [ORDER(row) for row in clocks],
                "clock_basis": basis, "clock_row_ordinal": ORDER(clock) if clock else None,
                "transform_time": clock["value"] if clock else None}
