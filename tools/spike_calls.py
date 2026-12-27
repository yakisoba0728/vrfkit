"""Timed bomb state and the thirteen BombEvents calls in the main stream."""
from __future__ import annotations

import continuous_effects as effects
import continuous_values as payload
from effect_updates import BOMB
from hold_interactions import USER
from inventory_slots import BUILDS, row_reference
from team_state import GAME
from wire_bits import WireError, check_typed_column, empty_payload, same_coordinates, valid_window

EVENTS = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C"
CACHE = EVENTS + "_ClassNetCache"
BOT = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C"
PLANT, START, STOP = "BombPlantedRPC", "BombDefuseStartRPC", "BombDefuseStopRPC"
HALF, DONE = "BombDefuseCheckpointReachedRPC", "BombDefusedRPC"
PICKUP, DROP, EXPLODE = "BombPickedUpRPC", "BombDroppedRPC", "BombExplodedRPC"
BEGIN, CANCEL = "BombPlantStartRPC", "BombPlantCancelRPC"
CARRIER_KILLED, PLANTER_KILLED, DEFUSER_KILLED = "BombCarrierKilledRPC", "BombPlanterKilledRPC", "BombDefuserKilledRPC"
ATTEMPT_CALLS = {PLANT, START, HALF, DONE, STOP}
SITE_ONLY = {CANCEL, EXPLODE}
STATE, DEFUSER, SITE = "BombDefuseState", "CurrentDefuser", "PlantedAtSite"
SECTION, FLAG, PROGRESS = "CurrentDefuseSection", "BombHasBeenDefused", "DefuseProgress"
USING, CLOCK = "CurrentUsingComponent", "CurrentUsingStartTime"
ROUTES = {
    0: (CARRIER_KILLED, 1497581421), 1: (HALF, 1958841084), 2: (DONE, 1471924892),
    3: (DEFUSER_KILLED, 1331773180), 4: (START, 1686851053), 5: (STOP, 3965614756),
    6: (DROP, 3946197854), 7: (EXPLODE, 945187375), 8: (PICKUP, 1351192292),
    9: (CANCEL, 2895353423), 10: (PLANT, 3683940085), 11: (PLANTER_KILLED, 2635604806),
    12: (BEGIN, 4239199107),
}
SITE_ARG = ("PlantSite", 2721616182)
PLANTER_ARG = ("Planter", 3204108415)
ARGS = {
    PLANT: (("PlantLocation", 2873175244), ("BombPlanter", 2737763130), SITE_ARG),
    BEGIN: (PLANTER_ARG, SITE_ARG), CANCEL: (SITE_ARG,), EXPLODE: (SITE_ARG,),
    CARRIER_KILLED: (("OldCarrier", 3650253119),), PLANTER_KILLED: (PLANTER_ARG,),
    DEFUSER_KILLED: (("ShooterCharacter", 3160740819),),
    PICKUP: (("NewBombHolder", 143321527),), DROP: (("OldBombHolder", 2540096549),),
    START: (("Defuser", 1324040165),),
    HALF: (("Defuser", 1324040165), ("CheckpointNumber", 4019761052), ("Progress", 1974666688)),
    DONE: (("DefusingCharacter", 2403630779),),
}
PAWN_ARG = {PLANT: "BombPlanter", BEGIN: "Planter", START: "Defuser", HALF: "Defuser",
            DONE: "DefusingCharacter", CARRIER_KILLED: "OldCarrier", PLANTER_KILLED: "Planter",
            DEFUSER_KILLED: "ShooterCharacter", PICKUP: "NewBombHolder", DROP: "OldBombHolder"}
SLOTS = {
    BOMB: {16: (SITE, 1767712565), 17: (FLAG, 3575627530), 18: (STATE, 1734112453),
           19: (DEFUSER, 199454979), 20: (PROGRESS, 195753536), 22: (SECTION, 899085191)},
    USER: {2: (USING, 2976205367), 5: (CLOCK, 2319860043)},
}
NAMES = {key for slots in SLOTS.values() for key, _ in slots.values()}
PROJECTIONS = {
    **dict.fromkeys((*PAWN_ARG.values(), "PlantSite", "CheckpointNumber",
                     SITE, STATE, SECTION, DEFUSER, USING), "value_i64"),
    **dict.fromkeys(("Progress", PROGRESS, CLOCK), "value_f64"),
    "PlantLocation": "value_str", FLAG: "value_bool",
}
HEADS = {fn + "." + row[0][0] for fn, row in ARGS.items()} | {STOP} | SITE_ONLY | NAMES


def relevant(row):
    group, h = row["group_path"], row["handle"]
    name = (row["field_name"] or "").partition(".")[0]
    if group == CACHE:
        return h in ROUTES or name in ARGS or name == STOP
    return group in SLOTS and (h in SLOTS[group] or name in NAMES)


def call_key(row):
    """Coordinates shared by adjacent parameters of a BombEvents invocation."""
    return (row.get("actor_net_guid"), row.get("object_net_guid"), row.get("packet_id"),
            row["time_ms"], row.get("channel_index"), row.get("group_path"))


def scoped_call(key):
    actor, component, packet, _, _, path = key
    return bool(actor and component and actor != component and packet is not None and path == CACHE)


def grouped(rows):
    return effects.split_calls(rows, HEADS)


def empty_parameters(row):
    """A parameterized call with every argument omitted retains its nine-bit envelope."""
    return (valid_window(row["raw_bits"], row["bit_count"], 9) and row["raw_bits"] == bytes(2)
            and all(row[key] is None for key in ("value_i64", "value_f64", "value_str", "value_bool")))


omitted_site = empty_parameters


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
                or active["class_path"] not in GAME or not obj or obj & 1
                or self.registry.get(obj) != ("Comp_BombEvents", first["actor_net_guid"])):
            raise WireError("spike_event")
        fn = route[0]
        if fn == STOP:
            if (len(rows) != 1 or first["field_name"] != STOP or first["compatible_checksum"] is not None
                    or not empty_payload(first)):
                raise WireError("spike_stop")
            check_typed_column(first, None, "spike_stop")
            return {"function": STOP}
        if fn in SITE_ONLY and first["field_name"] == fn:
            if (len(rows) != 1 or first["compatible_checksum"] is not None
                    or not omitted_site(first)):
                raise WireError("spike_empty_site")
            return {"function": fn, "site": None}
        needed = {k for k, _ in ARGS[fn]} - {"PlantSite"}
        args = effects.command_parameters(rows, self.layouts[fn], needed, PROJECTIONS, reason="spike_projection")
        if fn in SITE_ONLY:
            return {"function": fn, "site": _site(args["PlantSite"])}
        who = row_reference(args[PAWN_ARG[fn]])
        pawn = self._pawn(who, first)
        info = {"function": fn, "character_net_guid": who, "character_class": pawn["class_path"],
                "character_open_ordinal": pawn["physical_row_ordinal"]}
        if fn in (PLANT, BEGIN):
            info["site"] = _site(args["PlantSite"]) if "PlantSite" in args else None
            if fn == PLANT:
                info["position"] = payload.transform(args["PlantLocation"])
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
        guid = row_reference(row)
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
        opened = self.actors.on_channel(row)
        if not same_coordinates(row, row) or not opened or actor & 1:
            raise WireError("spike_actor")
        group, h, name = row["group_path"], row["handle"], row["field_name"]
        if group == CACHE:
            return self._rpc(rows, opened)
        pair = name, row["compatible_checksum"]
        if (len(rows) != 1 or SLOTS.get(group, {}).get(h) != pair
                or self.declared.get(group, {}).get(h) != pair):
            raise WireError("spike_field")
        if group == USER:
            if not obj or obj & 1 or self.registry.get(obj) != ("InteractableUser", actor):
                raise WireError("spike_component")
        elif obj is not None or opened["class_path"] != BOMB:
            raise WireError("spike_bomb")
        check_typed_column(row, PROJECTIONS[name], "spike_projection")
        return {"property": name, "value": self._value(row, name)}
