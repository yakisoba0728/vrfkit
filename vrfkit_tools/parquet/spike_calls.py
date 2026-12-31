"""Validate build-specific slot identities before decoding bomb RPCs."""
from __future__ import annotations

from ..wire import WireError, check_typed_column, empty_payload, same_coordinates
from .hold_interactions import USER
from .inventory_slots import BUILDS, row_reference
from .parameters import parameters, scalar, small, split_calls, transform
from .player_identity import GAME

# Keep the shared event names available through the existing decoder module.
from .spike_events import (
    ARGS, BEGIN, BOMB, BOT, CACHE, CANCEL, CARRIER_KILLED, DEFUSER, DEFUSER_KILLED, DONE, DROP, EVENTS,
    EXPLODE, FLAG, HALF, PICKUP, PLANT, PLANTER_KILLED, PROGRESS, SECTION, SITE, SITE_EFFECT, SITE_LETTERS,
    START, STATE, STOP, bomb_destinations, call_key, empty_parameters, plant_site_evidence, scoped_call,
)

USING, CLOCK = "CurrentUsingComponent", "CurrentUsingStartTime"
ATTEMPT_CALLS = {PLANT, START, HALF, DONE, STOP}
SITE_ONLY = {CANCEL, EXPLODE}
ROUTES = dict(enumerate((
    (CARRIER_KILLED, 1497581421), (HALF, 1958841084), (DONE, 1471924892), (DEFUSER_KILLED, 1331773180),
    (START, 1686851053), (STOP, 3965614756), (DROP, 3946197854), (EXPLODE, 945187375), (PICKUP, 1351192292),
    (CANCEL, 2895353423), (PLANT, 3683940085), (PLANTER_KILLED, 2635604806), (BEGIN, 4239199107))))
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
