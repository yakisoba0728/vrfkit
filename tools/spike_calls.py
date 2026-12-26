"""Timed bomb state and exact spike RPCs for replay effect records.

The stop RPC has an empty body. Its identity comes from the cache route and
game state component. It carries neither a defuser nor a bomb reference.
"""
from __future__ import annotations

import continuous_effects as effects
import continuous_values as payload
from effect_updates import BOMB
from hold_interactions import USER
from inventory_slots import BUILDS, reference
from team_state import GAME
from wire_bits import WireError, check_typed_column, same_coordinates

EVENTS = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C"
CACHE = EVENTS + "_ClassNetCache"
BOT = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C"
PLANT, START, STOP = "BombPlantedRPC", "BombDefuseStartRPC", "BombDefuseStopRPC"
HALF, DONE = "BombDefuseCheckpointReachedRPC", "BombDefusedRPC"
STATE, DEFUSER, SITE = "BombDefuseState", "CurrentDefuser", "PlantedAtSite"
SECTION, FLAG, PROGRESS = "CurrentDefuseSection", "BombHasBeenDefused", "DefuseProgress"
USING, CLOCK = "CurrentUsingComponent", "CurrentUsingStartTime"
ROUTES = {1: (HALF, 1958841084), 2: (DONE, 1471924892), 4: (START, 1686851053),
          5: (STOP, 3965614756), 10: (PLANT, 3683940085)}
ARGS = {
    PLANT: (("PlantLocation", 2873175244), ("BombPlanter", 2737763130), ("PlantSite", 2721616182)),
    START: (("Defuser", 1324040165),),
    HALF: (("Defuser", 1324040165), ("CheckpointNumber", 4019761052), ("Progress", 1974666688)),
    DONE: (("DefusingCharacter", 2403630779),),
}
SLOTS = {
    BOMB: {16: (SITE, 1767712565), 17: (FLAG, 3575627530), 18: (STATE, 1734112453),
           19: (DEFUSER, 199454979), 20: (PROGRESS, 195753536), 22: (SECTION, 899085191)},
    USER: {2: (USING, 2976205367), 5: (CLOCK, 2319860043)},
}
NAMES = {key for slots in SLOTS.values() for key, _ in slots.values()}
PROJECTIONS = {
    **dict.fromkeys(("Defuser", "BombPlanter", "PlantSite", "CheckpointNumber", "DefusingCharacter",
                     SITE, STATE, SECTION, DEFUSER, USING), "value_i64"),
    **dict.fromkeys(("Progress", PROGRESS, CLOCK), "value_f64"),
    "PlantLocation": "value_str", FLAG: "value_bool",
}
HEADS = {fn + "." + row[0][0] for fn, row in ARGS.items()} | {STOP} | NAMES


def relevant(row):
    group, h = row["group_path"], row["handle"]
    name = (row["field_name"] or "").partition(".")[0]
    if group == CACHE:
        return h in ROUTES or name in ARGS or name == STOP
    return group in SLOTS and (h in SLOTS[group] or name in NAMES)


def grouped(rows):
    return effects.split_calls(rows, HEADS)


def _ref(row):
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def _site(row):
    code = payload.small(row, 2, "value_i64")
    if code not in (1, 2):
        raise WireError("spike_site")
    return code


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.layouts = {fn: effects.signature(fn, dict(enumerate(args)), declared.get(EVENTS + ":" + fn, {}))
                        for fn, args in ARGS.items()}

    def _pawn(self, guid, row):
        opened = self.actors.at(guid, row)
        if (not opened or guid & 1
                or not (opened["class_path"].endswith("_PC_C") or opened["class_path"] == BOT)):
            raise WireError("spike_pawn")
        return opened

    def _rpc(self, rows, active):
        first = rows[0][1]
        h, obj = first["handle"], first["object_net_guid"]
        route = ROUTES.get(h)
        if (not route or self.declared.get(CACHE, {}).get(h) != route
                or active["class_path"] not in GAME or not obj or obj == first["actor_net_guid"] or obj & 1
                or self.registry.get(obj) != ("Comp_BombEvents", first["actor_net_guid"])):
            raise WireError("spike_event")
        fn = route[0]
        if fn == STOP:
            if (len(rows) != 1 or first["field_name"] != STOP or first["compatible_checksum"] is not None
                    or type(first["bit_count"]) is not int or first["bit_count"] != 0 or first["raw_bits"] is not None):
                raise WireError("spike_stop")
            check_typed_column(first, None, "spike_stop")
            return {"function": STOP}
        needed = {k for k, _ in ARGS[fn]} - {"PlantSite"}
        args = effects.command_parameters(rows, self.layouts[fn], needed, PROJECTIONS, reason="spike_projection")
        who = _ref(args[{PLANT: "BombPlanter", DONE: "DefusingCharacter"}.get(fn, "Defuser")])
        pawn = self._pawn(who, first)
        info = {"function": fn, "character_net_guid": who, "character_class": pawn["class_path"],
                "character_open_ordinal": pawn["physical_row_ordinal"]}
        if fn == PLANT:
            info.update(position=payload.transform(args["PlantLocation"]),
                        site=_site(args["PlantSite"]) if "PlantSite" in args else None)
        elif fn == HALF:
            number = payload.scalar(args["CheckpointNumber"], "<i", "value_i64")
            progress = payload.scalar(args["Progress"], "<d", "value_f64")
            if number != 1 or progress <= 0:
                raise WireError("spike_checkpoint")
            info.update(checkpoint_number=number, progress=progress)
        return info

    def _value(self, row, name):
        if name == SITE:
            return _site(row)
        if name == FLAG:
            return bool(payload.small(row, 1, "value_bool"))
        if name == STATE:
            value = payload.small(row, 2, "value_i64")
            if value > 2:
                raise WireError("spike_state")
            return value
        if name == SECTION:
            value = payload.scalar(row, "<i", "value_i64")
            if value not in (1, 2):
                raise WireError("spike_section")
            return value
        if name in (PROGRESS, CLOCK):
            return payload.scalar(row, "<d" if name == PROGRESS else "<f", "value_f64")
        guid = _ref(row)
        if guid and name == DEFUSER:
            self._pawn(guid, row)
        if guid and name == USING:
            label, outer = self.registry.get(guid, (None, None))
            # Placed plant destinations have static (odd) Usable references.
            if label != "Usable" or not outer or outer == row["actor_net_guid"]:
                raise WireError("spike_use")
        return guid

    def decode(self, rows):
        if not rows or self.build not in BUILDS:
            raise WireError("spike_build_or_rows")
        row = rows[0][1]
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        opened = self.actors.at(actor, row)
        if not same_coordinates(row, row) or not opened or actor & 1 or opened["channel_index"] != row["channel_index"]:
            raise WireError("spike_actor")
        group, h, name = row["group_path"], row["handle"], row["field_name"]
        if group == CACHE:
            return self._rpc(rows, opened)
        pair = name, row["compatible_checksum"]
        if (len(rows) != 1 or SLOTS.get(group, {}).get(h) != pair
                or self.declared.get(group, {}).get(h) != pair):
            raise WireError("spike_field")
        if group == USER:
            if not obj or obj == actor or obj & 1 or self.registry.get(obj) != ("InteractableUser", actor):
                raise WireError("spike_component")
        elif obj is not None or opened["class_path"] != BOMB:
            raise WireError("spike_bomb")
        check_typed_column(row, PROJECTIONS[name], "spike_projection")
        return {"property": name, "value": self._value(row, name)}
