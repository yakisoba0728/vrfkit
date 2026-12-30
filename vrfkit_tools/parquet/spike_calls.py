"""Bomb event coordinates and the independent sources of plant site evidence."""
from __future__ import annotations

import re
from collections import Counter

from ..wire import VALUE_COLUMNS, WireError, check_typed_column, empty_payload, same_coordinates, valid_window
from .export_scan import character_asset
from .hold_interactions import USER
from .inventory_slots import BUILDS, row_reference
from .parameters import parameters, scalar, small, split_calls, transform
from .player_identity import GAME
from .reader import match_labels

BOMB = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
EVENTS = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C"
CACHE = EVENTS + "_ClassNetCache"
BOT = character_asset("AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade")
BEGIN = "BombPlantStartRPC"
PLANT = "BombPlantedRPC"
CANCEL = "BombPlantCancelRPC"
START = "BombDefuseStartRPC"
HALF = "BombDefuseCheckpointReachedRPC"
STOP = "BombDefuseStopRPC"
DONE = "BombDefusedRPC"
EXPLODE = "BombExplodedRPC"
PICKUP, DROP = "BombPickedUpRPC", "BombDroppedRPC"
PLANTER_KILLED = "BombPlanterKilledRPC"
CARRIER_KILLED = "BombCarrierKilledRPC"
DEFUSER_KILLED = "BombDefuserKilledRPC"
SITE = "PlantedAtSite"
STATE = "BombDefuseState"
DEFUSER = "CurrentDefuser"
SECTION = "CurrentDefuseSection"
PROGRESS = "DefuseProgress"
FLAG = "BombHasBeenDefused"
SITE_EFFECT = "MulticastActivateBombSiteEffects.BombLocation"
SITE_LETTERS = dict(enumerate("ABC"))


def call_key(row):
    return tuple(row.get(k) for k in ("actor_net_guid", "object_net_guid", "packet_id",
                                      "time_ms", "channel_index", "group_path"))


def scoped_call(key) -> bool:
    actor, component, packet, _, _, group = key
    return bool(actor and component and actor != component and packet is not None and group == CACHE)


def empty_parameters(row) -> bool:
    return (valid_window(row.get("raw_bits"), row.get("bit_count"), 9)
            and row["raw_bits"] == bytes(2) and all(row.get(k) is None for k in VALUE_COLUMNS))


def bomb_destinations(source, counts: Counter, key: str, *, optional=False):
    select = match_labels("path", prefixes=("BombDestination_",))
    names, conflicts = source.names(select=select, optional=optional)
    counts[key] += len(conflicts)
    return {guid: (match[1] if (match := re.match("BombDestination_([A-Z])", name)) else None, name)
            for guid, name in names.items()}


def plant_site_evidence(prop, rpc, destination, *, planted, complete, unreadable, ambiguous=False):
    """Only an intact invocation can make omission an implicit A."""
    observed = None
    if ambiguous:
        reason = "ambiguous"
    elif prop is not None and rpc is not None and prop != rpc:
        reason = "conflict"
    elif prop is not None or rpc is not None:
        observed = rpc if prop is None else prop
        reason = "rpc" if prop is None else "property" if rpc is None else "both"
    elif unreadable:
        reason = "unreadable"
    elif complete:
        reason = "omitted"
    else:
        reason = "incomplete" if planted else None
    site = 0 if reason == "omitted" else observed
    agrees = SITE_LETTERS.get(site) == destination if destination and site is not None else None
    return site, dict(observed_site_index=observed, site_source=reason,
                      destination_site=destination, site_agrees_with_destination=agrees)

USING, CLOCK = "CurrentUsingComponent", "CurrentUsingStartTime"
ATTEMPT_CALLS = {PLANT, START, HALF, DONE, STOP}
SITE_ONLY = {CANCEL, EXPLODE}
ROUTES = dict(enumerate((
    (CARRIER_KILLED, 1497581421), (HALF, 1958841084), (DONE, 1471924892), (DEFUSER_KILLED, 1331773180),
    (START, 1686851053), (STOP, 3965614756), (DROP, 3946197854), (EXPLODE, 945187375), (PICKUP, 1351192292),
    (CANCEL, 2895353423), (PLANT, 3683940085), (PLANTER_KILLED, 2635604806), (BEGIN, 4239199107))))
_SITE = ("PlantSite", 2721616182)
_PLANTER = ("Planter", 3204108415)
_DEFUSER = ("Defuser", 1324040165)
ARGS = {
    PLANT: (("PlantLocation", 2873175244), ("BombPlanter", 2737763130), _SITE),
    BEGIN: (_PLANTER, _SITE), CANCEL: (_SITE,), EXPLODE: (_SITE,), START: (_DEFUSER,),
    HALF: (_DEFUSER, ("CheckpointNumber", 4019761052), ("Progress", 1974666688)),
    DONE: (("DefusingCharacter", 2403630779),), CARRIER_KILLED: (("OldCarrier", 3650253119),),
    PLANTER_KILLED: (_PLANTER,), DEFUSER_KILLED: (("ShooterCharacter", 3160740819),),
    PICKUP: (("NewBombHolder", 143321527),), DROP: (("OldBombHolder", 2540096549),),
}
PAWN_ARG = {fn: slots[int(fn == PLANT)][0] for fn, slots in ARGS.items() if fn not in SITE_ONLY}
SLOTS = {
    USER: {2: (USING, 2976205367), 5: (CLOCK, 2319860043)},
    BOMB: {16: (SITE, 1767712565), 17: (FLAG, 3575627530), 18: (STATE, 1734112453),
           19: (DEFUSER, 199454979), 20: (PROGRESS, 195753536), 22: (SECTION, 899085191)},
}
NAMES = {name for slots in SLOTS.values() for name, _ in slots.values()}
HEADS = {fn + "." + args[0][0] for fn, args in ARGS.items()} | NAMES | SITE_ONLY | {STOP}
PROJECTIONS = {
    **dict.fromkeys((*PAWN_ARG.values(), "PlantSite", "CheckpointNumber", SITE, STATE, DEFUSER, SECTION, USING), "value_i64"),
    **dict.fromkeys((PROGRESS, CLOCK, "Progress"), "value_f64"), "PlantLocation": "value_str", FLAG: "value_bool",
}


def relevant(row):
    group, h = row["group_path"], row["handle"]
    fn = (row["field_name"] or "").partition(".")[0]
    if group == CACHE:
        return h in ROUTES or fn in ARGS or fn == STOP
    return group in SLOTS and (h in SLOTS[group] or fn in NAMES)


def grouped(rows):
    return split_calls(rows, HEADS)


def _site(row):
    number = small(row, 2)
    if number not in (1, 2):
        raise WireError("spike_site")
    return number


class Decoder:
    """Decode declared bomb events for the strict evidence readers."""

    def __init__(self, roster):
        self.roster = roster

    def _pawn(self, guid, row):
        opened = self.roster.actors.at(guid, row)
        if not opened or guid & 1 or not (opened["class_path"].endswith("_PC_C") or opened["class_path"] == BOT):
            raise WireError("spike_pawn")
        return opened

    def _value(self, name, row):
        if name == SITE:
            return _site(row)
        if name == FLAG:
            return small(row, 1, boolean=True)
        if name == STATE:
            code = small(row, 2)
            if code == 3:
                raise WireError("spike_state")
            return code
        if name == SECTION:
            code = scalar(row, "i")
            if code not in (1, 2):
                raise WireError("spike_section")
            return code
        if name in (PROGRESS, CLOCK):
            return scalar(row, "d" if name == PROGRESS else "f")
        value = row_reference(row)
        if value and name == DEFUSER:
            self._pawn(value, row)
        if value and name == USING:
            label, owner = self.roster.registry.get(value, (None, None))
            if label != "Usable" or not owner or owner == row["actor_net_guid"]:
                raise WireError("spike_use")
        return value

    def _call(self, run, opened):
        first = run[0][1]
        h, obj = first["handle"], first["object_net_guid"]
        route = ROUTES.get(h)
        if (not route or self.roster.declared.get(CACHE, {}).get(h) != route or opened["class_path"] not in GAME
                or not obj or obj & 1 or self.roster.registry.get(obj) != ("Comp_BombEvents", first["actor_net_guid"])):
            raise WireError("spike_event")
        fn, _ = route
        if fn == STOP:
            if (len(run) != 1 or first["field_name"] != STOP or first["compatible_checksum"] is not None
                    or not empty_payload(first)):
                raise WireError("spike_stop")
            check_typed_column(first, None, "spike_stop")
            return dict(function=STOP)
        if fn in SITE_ONLY and first["field_name"] == fn:
            if len(run) != 1 or first["compatible_checksum"] is not None or not empty_parameters(first):
                raise WireError("spike_empty_site")
            return dict(function=fn, site=None)
        slots = dict(enumerate(ARGS[fn]))
        required = {name for name, _ in ARGS[fn]} - {"PlantSite"}
        declared = self.roster.declared.get(EVENTS + ":" + fn, {})
        args = parameters(run, fn, slots, declared, required)
        for name, row in args.items():
            check_typed_column(row, PROJECTIONS[name], "spike_projection")
        if fn in SITE_ONLY:
            return dict(function=fn, site=_site(args["PlantSite"]))
        actor = row_reference(args[PAWN_ARG[fn]])
        pawn = self._pawn(actor, first)
        result = dict(function=fn, character_net_guid=actor, character_class=pawn["class_path"],
                      character_open_ordinal=pawn["physical_row_ordinal"])
        if fn in (PLANT, BEGIN):
            result["site"] = _site(args["PlantSite"]) if "PlantSite" in args else None
            if fn == PLANT:
                result["position"] = transform(args["PlantLocation"])
        if fn == HALF:
            checkpoint, progress = scalar(args["CheckpointNumber"], "i"), scalar(args["Progress"], "d")
            if checkpoint != 1 or progress <= 0:
                raise WireError("spike_checkpoint")
            result.update(checkpoint_number=checkpoint, progress=progress)
        return result

    def decode(self, run):
        if not run or self.roster.build not in BUILDS:
            raise WireError("spike_build_or_rows")
        row = run[0][1]
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        path, h, name = row["group_path"], row["handle"], row["field_name"]
        opened = self.roster.actors.on_channel(row)
        if not same_coordinates(row, row) or not opened or actor & 1:
            raise WireError("spike_actor")
        if path == CACHE:
            return self._call(run, opened)
        signature = name, row["compatible_checksum"]
        if (len(run) != 1 or SLOTS.get(path, {}).get(h) != signature
                or self.roster.declared.get(path, {}).get(h) != signature):
            raise WireError("spike_field")
        if path == USER:
            if not obj or obj & 1 or self.roster.registry.get(obj) != ("InteractableUser", actor):
                raise WireError("spike_component")
        elif obj is not None or opened["class_path"] != BOMB:
            raise WireError("spike_bomb")
        check_typed_column(row, PROJECTIONS[name], "spike_projection")
        return dict(property=name, value=self._value(name, row))
