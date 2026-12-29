"""Attribute location effects to gunfire only after the call and actor checks agree."""
from __future__ import annotations

import math

from ..wire import WireError
from . import continuous_effects as effects
from .ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES
from .equippable_table import FIREARM_CLASSES
from .export_scan import release_builds
from .inventory_slots import BUILDS
from .parameters import CACHE, TAGS, ref, rotation, scalar, small, split_calls, transform
from .player_identity import PLAYER_STATE_GROUPS

BASE = "/Script/ShooterGame.ReplayEffectComponent"
CNC = BASE + CACHE
PLAY = "ReplayPlayContinuousEffectAtLocation"
STOP = "ReplayStopContinuousEffectAtLocation"
COMMANDS = {PLAY: (0, 351127592), STOP: (2, 22432644)}
CONTROLLER = "/Game/Characters/_Core/Base{0}Controller.Base{0}Controller_C"
JANUS = effects.SOURCE_FIRST | release_builds("12.05 12.06")
OLD_OBJECTS = release_builds("11.06 11.07 11.08 11.09 11.10 11.11")
PLAY_ONLY = release_builds("12.10 12.11")
UNMEASURED = release_builds("13.00")
IDENTITY = tuple(zip(("EffectID", "SourceID", "bLocalEffect", "bTransient"),
                     (2251343646, 3053323779, 2037285509, 2529322967), strict=True))
PLAY_FIELDS = {0: effects.ARGS[0], 5: effects.ARGS[1], 6: effects.ARGS[2], 10: effects.ARGS[6], 14: effects.ARGS[10],
               26: ("248", 598402184), 27: ("249", 2526428638), 28: effects.ARGS[32], 29: effects.ARGS[31]}
REQUIRED = {PLAY: effects.REQUIRED | {"EffectContainer", "WaitOnReplicationActor", "248", "249", "StartMovementTime"},
            STOP: effects.REQUIRED | {"StopMovementTime"}}
FIRE_STATES = frozenset(("FiringState", "ZoomedFiringState", "SecondaryModeFiringState", "BurstFiringState",
                         "FiringStateBurst", "FiringStateAirBurst", "FiringState_FXC_Selector", "ZoomedFiringState_FXC_Selector"))
ABILITY_GUNS = {path: path.split("/")[3] for path, spec in ABILITY_CLASSES.items()
                if spec.actor_category == "ability_weapon" and path.rsplit(".", 1)[-1].startswith("Gun_")}
ANONYMOUS = "65535"
OBJECTS = ("FiringState.FiringState", "FiringState.FiringPlayerState", ANONYMOUS, "FXC.EffectContext")
FLOATS = tuple("FiringState." + name for name in ("NumProjectiles", "BurstShotNumber", "AmmoRemaining",
                                                  "TracerOption", "RandomSeed", "YawSwitch"))
FLOAT_TAGS = {"Gameplay.PlayPingChatMsg", *FLOATS,
              *("FXC." + key for key in ("Distance", "Delay", "Duration", "Explosion.WindupDuration", "Explosion.Range",
                                          "Flag", "Radius", "Rate", "Reserve", "Max", "Current", "Scale"))}
VECTOR_TAGS = {"248", "FXC.Direction", "FXC.Explosion.Dimensions", "FXC.Explosion.Range",
               "FXC.FinalLocation", "FXC.StartLocation", "FXC.Right"}
OBJECT_TAGS = {*OBJECTS, "FXC.Object", "FXC.Component"}
ATTACK = "FiringState.AttackVector."


def grouped(fields, build):
    initial = "SourceID" if build in effects.SOURCE_FIRST else "EffectID"
    return split_calls(fields, {PLAY + ".EffectContainer", STOP + "." + initial})


def _layout(fn, build):
    ids = IDENTITY if fn == PLAY else effects.ID
    if build in effects.SOURCE_FIRST:
        ids = (ids[1], ids[0], *ids[2:])
    body = PLAY_FIELDS if fn == PLAY else {4: ("StopMovementTime", 244888268)}
    return body | dict(enumerate(ids, 1 if fn == PLAY else 0))


def _values(tags, fields, name, head):
    result = {}
    if name not in fields:
        return result
    for tag, value in effects.pairs(fields[name], name, head, limit=15):
        if name == "ObjectValues" and tag == 65535 and tag not in tags:
            key = ANONYMOUS
        else:
            key, checksum = tags.get(tag, (None, None))
            if not key or key == ANONYMOUS or checksum != 0:
                raise WireError("location_tag")
        if key in result:
            raise WireError("location_duplicate_tag")
        result[key] = value
    return result


def _vectors(numbers, vectors):
    if (list(numbers) != [key for key in FLOATS if key in numbers] or FLOATS[0] not in numbers
            or FLOATS[4] not in numbers or any(not v.is_integer() or v <= 0 and k != FLOATS[4] for k, v in numbers.items())):
        raise WireError("location_firing_values")
    if (any(numbers.get(FLOATS[i], 1) > bound for i, bound in ((1, 99), (2, 99), (5, 31)))
            or numbers.get(FLOATS[3], 1) != 1 or abs(numbers[FLOATS[4]]) > 2**31):
        raise WireError("location_firing_range")
    count = int(numbers[FLOATS[0]])
    if (count not in (1, 2, 3, 12, 15) or list(vectors) != [ATTACK + str(i) for i in range(1, count + 1)]
            or any(abs(math.hypot(*xyz) - 1) > 1.e-6 for xyz in vectors.values())):
        raise WireError("location_projectiles")
    return count


def _noise(guid, registry):
    for expected in ("WrappedNoiseEventData", "Default__FiringStateComponent", "/Script/ShooterGame"):
        value, parent = registry.get(guid, (None, None))
        if not guid or not guid & 1 or expected != value:
            raise WireError("location_noise")
        guid = parent
    if guid is not None:
        raise WireError("location_noise")


def _profile(build, event, row, registry):
    stopped = event["function"] == STOP
    if build in UNMEASURED or stopped and build in PLAY_ONLY:
        raise WireError("location_unmeasured_build")
    if stopped:
        if event["movement_time"] != -1:
            raise WireError("location_stop_clock")
        return None
    objects, vectors, numbers = (event[k] for k in ("objects", "vectors", "floats"))
    side, waiting = event["alliance_filter"], event["wait_on_actor_net_guid"]
    if (side not in (None, 1, 3) or waiting & 1 or len(numbers) > 6 or len(objects) > (3 if build in OLD_OBJECTS else 4)
            or side is None and (vectors or not (numbers or objects))
            or side is not None and numbers and not (vectors or objects)):
        raise WireError("location_list_shape")
    if (not FLOAT_TAGS.issuperset(numbers) or not OBJECT_TAGS.issuperset(objects)
            or any(k not in VECTOR_TAGS and not k.startswith(ATTACK) for k in vectors)):
        raise WireError("location_unmeasured_tag")
    receiver = row["actor_net_guid"], row["object_net_guid"]
    if ANONYMOUS not in objects and not any(k.startswith("FiringState.") for k in (*objects, *vectors, *numbers)):
        if any(not value or value & 1 or value in receiver for value in objects.values()):
            raise WireError("location_object")
        return None
    if tuple(objects) not in (OBJECTS, (*OBJECTS[:2], OBJECTS[-1])) or side != 3 or waiting:
        raise WireError("location_firing_objects")
    if ANONYMOUS in objects:
        _noise(objects[ANONYMOUS], registry)
    state, player, pawn = (objects[OBJECTS[i]] for i in (0, 1, 3))
    label, weapon = registry.get(state, (None, None))
    ids = (*receiver, pawn, player, state, weapon)
    if label not in FIRE_STATES or len(set(ids)) != len(ids) or not all(k and k % 2 == 0 for k in ids):
        raise WireError("location_firing_state")
    return dict(character_net_guid=pawn, player_state_net_guid=player, weapon_net_guid=weapon, state_net_guid=state,
                state_path=label, noise_net_guid=objects.get(ANONYMOUS), projectile_count=_vectors(numbers, vectors),
                attack_vectors=list(vectors.values()), burst_shot_number=numbers.get(FLOATS[1]),
                ammo_remaining=numbers.get(FLOATS[2]))


def _link(firing, row, actors):
    live = {name: actors.at(firing[name + "_net_guid"], row) for name in ("character", "player_state", "weapon")}
    if (not all(live.values()) or live["player_state"]["class_path"] not in PLAYER_STATE_GROUPS
            or live["character"]["class_path"] not in CHARACTER_CLASSES):
        raise WireError("location_firing_actor")
    weapon = live["weapon"]["class_path"]
    if weapon not in FIREARM_CLASSES and ABILITY_GUNS.get(weapon) != CHARACTER_CLASSES[live["character"]["class_path"]]:
        raise WireError("location_weapon")
    return dict(firing, weapon_class=weapon, **{k + "_open_ordinal": v["physical_row_ordinal"] for k, v in live.items()})


class Decoder:
    def __init__(self, roster):
        self.build, self.actors = roster.build, roster.actors
        self.registry, self.declared = roster.registry, roster.declared
        self.tags = self.declared.get(TAGS, {})
        self.layout = {fn: _layout(fn, self.build) for fn in COMMANDS}

    def _read(self, run):
        if not run or self.build not in BUILDS:
            raise WireError("location_build_or_call")
        first = run[0][1]
        fn = (first["field_name"] or "").partition(".")[0]
        h = first["handle"]
        if (fn not in COMMANDS or first["group_path"] != CNC or COMMANDS[fn][0] != h
                or self.declared.get(CNC, {}).get(h) != (fn, COMMANDS[fn][1])):
            raise WireError("location_call")
        args = effects.command_parameters(run, fn, self.layout[fn], self.declared.get(BASE + ":" + fn, {}), REQUIRED[fn])
        number = scalar(args["EffectID"], "q")
        origin = effects.source_identifier(args["SourceID"], self.build in effects.INDEXED)
        local, transient = (small(args[k], 1, boolean=True) for k in ("bLocalEffect", "bTransient"))
        time = scalar(args["StartMovementTime" if fn == PLAY else "StopMovementTime"], "f")
        if number <= 0 or local or fn == PLAY and (time <= 0 or not transient):
            raise WireError("location_id_or_flags")
        event = dict(function=fn, effect_id=number, source_id=origin, local=local, transient=transient, movement_time=time)
        if fn == PLAY:
            event.update(effects.container(self.registry, args["EffectContainer"]),
                         wait_on_actor_net_guid=ref(args["WaitOnReplicationActor"]),
                         position=transform(args["248"]), rotation=rotation(args["249"]),
                         alliance_filter=small(args["AllianceFilter"], 3) if "AllianceFilter" in args else None,
                         floats=_values(self.tags, args, "FloatValues", 7),
                         vectors=_values(self.tags, args, "VectorValues", 11),
                         objects=_values(self.tags, args, "ObjectValues", 15))
        return event

    def inspect(self, run):
        event = self._read(run)
        row = run[0][1]
        try:
            firing = _profile(self.build, event, row, self.registry)
        except WireError as exc:
            return event, str(exc), None
        try:
            actor, obj = row["actor_net_guid"], row["object_net_guid"]
            live = self.actors.on_channel(row)
            path = CONTROLLER.format("Janus" if self.build in JANUS else "Replay")
            if (not live or live["class_path"] != path or not actor or actor & 1 or not obj or obj & 1
                    or self.registry.get(obj) != ("ReplayEffect", actor)):
                raise WireError("location_controller")
            event["controller_open_ordinal"] = live["physical_row_ordinal"]
            if event["function"] == PLAY:
                event["firing"] = _link(firing, row, self.actors) if firing else None
        except WireError as exc:
            if firing:
                event["firing_references"] = firing
            return event, "measured", str(exc)
        return event, "measured", "verified"
