"""Play and stop calls on a replay controller's ReplayEffect component.

This channel carries pings, armor healing, collection and other effects too.
Only a complete FiringState reference list, integral projectile count and
ordered unit vectors qualify as a firing event. A shot can have many vectors.
"""
from __future__ import annotations

from functools import lru_cache, partial
import math
import struct

from ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES
import continuous_effects as effects
import continuous_values as payload
from equippable_table import FIREARM_CLASSES
from export_scan import release_builds
from extract_input_actions import STATES
from inventory_slots import BUILDS, row_reference
from wire_bits import ExactBits, WireError

BASE = "/Script/ShooterGame.ReplayEffectComponent"
CNC = BASE + "_ClassNetCache"
PLAY = "ReplayPlayContinuousEffectAtLocation"
STOP = "ReplayStopContinuousEffectAtLocation"
ROUTES = {PLAY: (0, 351127592), STOP: (2, 22432644)}
JANUS = effects.SOURCE_FIRST | {effects.PREFIX + "12.05", effects.PREFIX + "12.06"}
LEGACY_OBJECTS = release_builds("11.06 11.07 11.08 11.09 11.10 11.11")
PLAY_ONLY = release_builds("12.10 12.11")
CONTROLLER = "/Game/Characters/_Core/Base{0}Controller.Base{0}Controller_C"
# The play's ID is declared in a different struct from the stop's ID.
PLAY_ID = (("EffectID", 2251343646), ("SourceID", 3053323779), ("bLocalEffect", 2037285509),
           ("bTransient", 2529322967))
SLOTS = {0: ("EffectContainer", 2464220081), 5: ("WaitOnReplicationActor", 320507500),
         6: ("FloatValues", 1776347100), 10: ("VectorValues", 303434240), 14: ("ObjectValues", 2603685570),
         26: ("248", 598402184), 27: ("249", 2526428638), 28: ("AllianceFilter", 2270825073),
         29: ("StartMovementTime", 2613419017)}
NEEDED = {PLAY: effects.REQUIRED | {"EffectContainer", "WaitOnReplicationActor", "248", "249", "StartMovementTime"},
          STOP: effects.REQUIRED | {"StopMovementTime"}}
FIRING = ("FiringState", "ZoomedFiringState", "SecondaryModeFiringState", "BurstFiringState",
          "FiringStateBurst", "FiringStateAirBurst", "FiringState_FXC_Selector", "ZoomedFiringState_FXC_Selector")
ABILITY_GUNS = {path: path.split("/")[3] for path, spec in ABILITY_CLASSES.items()
                if spec.actor_category == "ability_weapon" and path.rsplit(".", 1)[1].startswith("Gun_")}
FLOATS = ("FiringState.NumProjectiles", "FiringState.BurstShotNumber", "FiringState.AmmoRemaining",
          "FiringState.TracerOption", "FiringState.RandomSeed", "FiringState.YawSwitch")
# This index has no tag declaration. Never register a global name for it.
NO_TAG = "65535"
OBJECTS = ("FiringState.FiringState", "FiringState.FiringPlayerState", NO_TAG, "FXC.EffectContext")
FLOAT_TAGS = {*FLOATS, "Gameplay.PlayPingChatMsg", "FXC.Distance", "FXC.Delay", "FXC.Duration",
              "FXC.Explosion.WindupDuration", "FXC.Explosion.Range", "FXC.Flag", "FXC.Radius",
              "FXC.Rate", "FXC.Reserve", "FXC.Max", "FXC.Current", "FXC.Scale"}
VECTOR_TAGS = {"248", "FXC.Direction", "FXC.Explosion.Dimensions", "FXC.Explosion.Range",
               "FXC.FinalLocation", "FXC.StartLocation", "FXC.Right"}
OBJECT_TAGS = {*OBJECTS, "FXC.Component", "FXC.Object"}


def grouped(fields, build):
    return effects.split_calls(fields, {PLAY + ".EffectContainer",
                                       STOP + (".SourceID" if build in effects.SOURCE_FIRST else ".EffectID")})


def _signature(fn, build, declared):
    ids, start = (PLAY_ID, 1) if fn == PLAY else (effects.ID, 0)
    if build in effects.SOURCE_FIRST:
        ids = (ids[1], ids[0], *ids[2:])
    slots = SLOTS if fn == PLAY else {4: ("StopMovementTime", 244888268)}
    return effects.signature(fn, slots | dict(enumerate(ids, start)), declared.get(BASE + ":" + fn, {}))


def rotation(row):
    """Three presence flags with a non-zero uint16 after each present axis."""
    raw, width = row["raw_bits"], row["bit_count"]
    bits = ExactBits(raw, width)
    # A FlashTrap windup warning sent all three axes.
    if width not in (3, 19, 35, 51) or raw[-1] >> (width % 8):
        raise WireError("location_rotation_width")
    axes = []
    for _ in range(3):
        present = bits.read(1)
        short = bits.read(16) if present else 0
        if present and not short:
            raise WireError("location_rotation_zero")
        axes.append(short * (360. / 65536))
    bits.finish()
    s = row["value_str"]
    if s is not None:
        try:
            if (not s.startswith("rot(") or not s.endswith(")")
                    or struct.pack("<fff", *map(float, s[4:-1].split(","))) != struct.pack("<fff", *axes)):
                raise ValueError
        except (ValueError, OverflowError, struct.error) as error:
            raise WireError("location_rotation_text") from error
    return tuple(axes)


def _values(tags, kind, raw, width, text):
    result = {}
    for index, value in payload.pairs(kind, raw, width, text, head=payload.PAIR[kind] + 4, limit=15):
        if index == 65535 and index not in tags and kind == "ObjectValues":
            key = NO_TAG
        else:
            key, crc = tags.get(index, ("", None))
            if crc != 0 or not key or key == NO_TAG:
                raise WireError("location_tag")
        if key in result:
            raise WireError("location_duplicate_tag")
        result[key] = value
    return result


def _noise(registry, obj):
    for name in ("WrappedNoiseEventData", "Default__FiringStateComponent", "/Script/ShooterGame"):
        path, parent = registry.get(obj, (None, None))
        if not obj or not obj & 1 or path != name:
            raise WireError("location_noise")
        obj = parent
    if obj is not None:
        raise WireError("location_noise")


def _projectiles(floats, vectors):
    if (tuple(floats) != tuple(k for k in FLOATS if k in floats)
            or FLOATS[0] not in floats or FLOATS[4] not in floats
            or any(not n.is_integer() or (n <= 0 and k != FLOATS[4]) for k, n in floats.items())):
        raise WireError("location_firing_values")
    # The largest signed seed rounds up to 2**31 when serialized as f32.
    if (floats.get(FLOATS[1], 1) > 99 or floats.get(FLOATS[2], 1) > 99 or floats.get(FLOATS[3], 1) != 1
            or abs(floats[FLOATS[4]]) > 1 << 31 or floats.get(FLOATS[5], 1) > 31):
        raise WireError("location_firing_range")
    n = int(floats[FLOATS[0]])
    if (n not in (1, 2, 3, 12, 15) or list(vectors) != [f"FiringState.AttackVector.{i + 1}" for i in range(n)]
            or any(abs(math.hypot(*v) - 1) > 1e-6 for v in vectors.values())):
        raise WireError("location_projectiles")
    return n


def _profile(build, event, first, registry):
    if build == effects.PREFIX + "13.00" or (event["function"] == STOP and build in PLAY_ONLY):
        raise WireError("location_unmeasured_build")
    if event["function"] == STOP:
        if event["movement_time"] != -1:
            raise WireError("location_stop_clock")
        return None
    objects, vectors, floats = event["objects"], event["vectors"], event["floats"]
    alliance = event["alliance_filter"]
    if (alliance not in (None, 1, 3) or len(floats) > 6 or len(objects) > (3 if build in LEGACY_OBJECTS else 4)
            or event["wait_on_actor_net_guid"] & 1
            or (alliance is None and (vectors or not (floats or objects)))
            or (alliance is not None and floats and not (vectors or objects))):
        raise WireError("location_list_shape")
    if (not FLOAT_TAGS.issuperset(floats) or not OBJECT_TAGS.issuperset(objects)
            or any(k not in VECTOR_TAGS and not k.startswith("FiringState.AttackVector.") for k in vectors)):
        raise WireError("location_unmeasured_tag")
    owner = first["actor_net_guid"], first["object_net_guid"]
    if NO_TAG not in objects and not any(k.startswith("FiringState.") for t in (objects, vectors, floats) for k in t):
        if any(not obj or obj & 1 or obj in owner for obj in objects.values()):
            raise WireError("location_object")
        return None
    if (tuple(objects) not in (OBJECTS, (*OBJECTS[:2], OBJECTS[3]))
            or event["alliance_filter"] != 3 or event["wait_on_actor_net_guid"] != 0):
        raise WireError("location_firing_objects")
    if NO_TAG in objects:
        _noise(registry, objects[NO_TAG])
    state = objects[OBJECTS[0]]
    name, gun = registry.get(state, (None, None))
    ps, pawn = objects[OBJECTS[1]], objects[OBJECTS[3]]
    ids = (*owner, pawn, ps, gun, state)
    if name not in FIRING or len(set(ids)) != len(ids) or not all(k and not k & 1 for k in ids):
        raise WireError("location_firing_state")
    return {"character_net_guid": pawn, "player_state_net_guid": ps, "weapon_net_guid": gun,
            "state_net_guid": state, "state_path": name, "noise_net_guid": objects.get(NO_TAG),
            "projectile_count": _projectiles(floats, vectors), "attack_vectors": list(vectors.values()),
            "burst_shot_number": floats.get(FLOATS[1]), "ammo_remaining": floats.get(FLOATS[2])}


def _link_shot(firing, first, actors):
    pawn, ps, gun = (firing[k + "_net_guid"] for k in ("character", "player_state", "weapon"))
    who, player, weapon = (actors.at(k, first) for k in (pawn, ps, gun))
    if (not who or not player or not weapon or player["class_path"] not in STATES
            or who["class_path"] not in CHARACTER_CLASSES):
        raise WireError("location_firing_actor")
    path = weapon["class_path"]
    if path not in FIREARM_CLASSES and ABILITY_GUNS.get(path) != CHARACTER_CLASSES[who["class_path"]]:
        raise WireError("location_weapon")
    return dict(firing, character_open_ordinal=who["physical_row_ordinal"],
                player_state_open_ordinal=player["physical_row_ordinal"],
                weapon_open_ordinal=weapon["physical_row_ordinal"], weapon_class=path)


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.signatures = {fn: _signature(fn, build, declared) for fn in ROUTES}
        self._arrays = lru_cache(maxsize=4096)(partial(_values, dict(declared.get(effects.TAGS, {}))))

    def _parse(self, rows):
        if not rows or self.build not in BUILDS:
            raise WireError("location_build_or_call")
        first = rows[0][1]
        fn = (first["field_name"] or "").partition(".")[0]
        if (fn not in ROUTES or first["group_path"] != CNC or first["handle"] != ROUTES[fn][0]
                or self.declared.get(CNC, {}).get(first["handle"]) != (fn, ROUTES[fn][1])):
            raise WireError("location_call")
        args = effects.command_parameters(rows, self.signatures[fn], NEEDED[fn])
        number = payload.scalar(args["EffectID"], "<q", "value_i64")
        source = payload.source(args["SourceID"], self.build in effects.INDEXED_SOURCE)
        local = bool(payload.small(args["bLocalEffect"], 1, "value_bool"))
        transient = bool(payload.small(args["bTransient"], 1, "value_bool"))
        clock = payload.scalar(args["StartMovementTime" if fn == PLAY else "StopMovementTime"], "<f", "value_f64")
        if number <= 0 or local or (fn == PLAY and (clock <= 0 or not transient)):
            raise WireError("location_id_or_flags")
        event = {"function": fn, "effect_id": number, "source_id": source, "local": local, "transient": transient,
                 "movement_time": clock}
        if fn == STOP:
            return event

        def values(key):
            if key not in args:
                return {}
            r = args[key]
            return dict(self._arrays(key, r["raw_bits"], r["bit_count"], r["value_str"]))

        wait = args["WaitOnReplicationActor"]
        event.update(effects.container(self.registry, args["EffectContainer"]),
                     wait_on_actor_net_guid=row_reference(wait),
                     position=payload.transform(args["248"]), rotation=rotation(args["249"]),
                     alliance_filter=payload.small(args["AllianceFilter"], 3, "value_i64")
                     if "AllianceFilter" in args else None,
                     floats=values("FloatValues"), vectors=values("VectorValues"), objects=values("ObjectValues"))
        return event

    def inspect(self, rows):
        """Retain parsed commands separately from measured layout and live actor admission."""
        event = self._parse(rows)
        first = rows[0][1]
        try:
            firing = _profile(self.build, event, first, self.registry)
        except WireError as error:
            return event, str(error), None
        try:
            actor, obj = first["actor_net_guid"], first["object_net_guid"]
            opening = self.actors.on_channel(first)
            path = CONTROLLER.format("Janus" if self.build in JANUS else "Replay")
            if (not opening or opening["class_path"] != path or not actor or actor & 1
                    or not obj or obj & 1 or self.registry.get(obj) != ("ReplayEffect", actor)):
                raise WireError("location_controller")
            event["controller_open_ordinal"] = opening["physical_row_ordinal"]
            if event["function"] == PLAY:
                event["firing"] = _link_shot(firing, first, self.actors) if firing else None
        except WireError as error:
            if firing:
                event["firing_references"] = firing
            return event, "measured", str(error)
        return event, "measured", "verified"

    def decode(self, rows):
        event, profile, actors = self.inspect(rows)
        if profile != "measured" or actors != "verified":
            raise WireError(profile if profile != "measured" else actors)
        return event
