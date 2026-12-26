"""Effect manager updates, locational updates, and replay-only records.

The location manager inherits the argument layout of a component update.
A record has no EffectID and cannot stand in for an identified play or stop.
"""
from __future__ import annotations

import continuous_effects as effects
import continuous_values as payload
from effect_snapshots import manager, tagged
from inventory_slots import BUILDS, reference
import location_effects as location
from wire_bits import WireError

UPDATE = "MulticastUpdateContinuousEffect"
RECORD = "ReplayRecordContinuousEffect"
LOCATION = "/Script/ShooterGame.LocationalEffectManagerComponent_ClassNetCache"
ROUTES = {(effects.CNC, 3): (UPDATE, 946704760), (LOCATION, 8): (UPDATE, 946704760),
          (effects.CNC, 4): (RECORD, 3340554878)}
BOMB = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
SMOKE = ("/Game/Characters/Pandemic/S0/Ability_4/GameObject_Pandemic_4_SmokeZone."
         "GameObject_Pandemic_4_SmokeZone_C")
RECORDS = {
    ("/Game/GameModes/Bomb/FXC_Bomb_Ticking_Effects", BOMB): "tick",
    ("/Game/GameModes/Bomb/FXC_Bomb_While_Defusing", BOMB): "defuse",
    ("/Game/Characters/Pandemic/S0/Ability_4/FXC_Pandemic_4_SmokeDome", SMOKE): "smoke",
}
HALO = ("Gameplay.HasBomb", "Gameplay.NonVerbalComm")
FLOAT_UPDATES = {
    (), ("FXC.Percentage",), ("Gameplay.NonVerbalComm",), HALO, ("FXC.Intensity", "FXC.State"),
    ("FXC.Percentage", "FXC.Intensity"), ("FXC.Flag",), ("FXC.Count",), ("FXC.State",),
    ("FXC.UseAlternateSwappableAnimation",), ("FXC.Duration", "FXC.StopEvent"),
    ("FXC.State.Start",), ("FXC.Duration",),
}
COMPONENT_UPDATES = {
    ((), ("FXC.FinalLocation",), ("FXC.Component",)),
    (("FXC.State.Start", "FXC.Duration"), (), ("FXC.Component",)),
}
# Slots 1..10 in the play move three places for updates. The record instead
# keeps their original placement, with location, rotation and a world clock.
UPDATE_SLOTS = {i + 3: effects.BEFORE[i] for i in (1, 2, 6, 10)}
RECORD_SLOTS = {i: effects.BEFORE[i] for i in (0, 1, 2, 6, 10)} | {
    22: location.SLOTS[26], 23: location.SLOTS[27], 25: ("bLocalOnly", 1684335163),
    27: ("TimeStamp", 799335084), 28: location.SLOTS[28],
}
REQUIRED = {
    UPDATE: effects.REQUIRED | {"WaitOnReplicationActor"},
    RECORD: {"EffectContainer", "WaitOnReplicationActor", "248", "249", "TimeStamp", "AllianceFilter"},
}


def _update(build, args, target, loc, floats, vectors, objects):
    number = payload.scalar(args["EffectID"], "<q", "value_i64")
    source = payload.source(args["SourceID"], build in effects.INDEXED_SOURCE)
    local = bool(payload.small(args["bLocalEffect"], 1, "value_bool"))
    transient = bool(payload.small(args["bTransient"], 1, "value_bool"))
    if number <= 0 or local or transient != loc:
        raise WireError("effect_update_identity")
    if loc:
        kind = "Janus" if build in location.JANUS else "Replay"
        if (target["target_class"] != location.CONTROLLER.format(kind) or target["target_net_guid"] & 1
                or tuple(vectors) != ("FXC.StartLocation", "248") or objects or floats):
            raise WireError("effect_location_update")
    elif vectors or objects:
        if (tuple(floats), tuple(vectors), tuple(objects)) not in COMPONENT_UPDATES:
            raise WireError("effect_component_update")
    elif tuple(floats) not in FLOAT_UPDATES:
        raise WireError("effect_float_update")
    elif tuple(floats) == HALO and (floats[HALO[0]] not in (1., 2.) or floats[HALO[1]] != 1.):
        raise WireError("effect_custody_update")
    return {"effect_id": number, "source_id": source, "local": local, "transient": transient}


def _record(registry, args, target, floats, vectors, objects):
    info = effects.container(registry, args["EffectContainer"])
    kind = RECORDS.get((info["container_package"], target["target_class"]))
    stamp = payload.scalar(args["TimeStamp"], "<f", "value_f64")
    pos = payload.transform(args["248"])
    rot = location.rotation(args["249"])
    alliance = payload.small(args["AllianceFilter"], 3, "value_i64")
    local = bool(payload.small(args["bLocalOnly"], 1, "value_bool")) if "bLocalOnly" in args else None
    if not kind or stamp <= 0 or alliance != 3 or any(rot):
        raise WireError("effect_record")
    if kind == "smoke":
        if not local or objects or floats or tuple(vectors) != ("FXC.FinalLocation",):
            raise WireError("effect_smoke_record")
    else:
        if local is not None or any(pos) or vectors or tuple(objects) != ("FXC.EffectContext",):
            raise WireError("effect_bomb_record")
        context = objects["FXC.EffectContext"]
        if (not context or context & 1 or (context == target["target_net_guid"]) != (kind == "tick")
                or floats != ({"FXC.Rate": 1.} if kind == "defuse" else {})):
            raise WireError("effect_bomb_context")
    return {**info, "record_kind": kind, "time_stamp": stamp, "position": pos, "rotation": rot,
            "alliance_filter": alliance, "local_only": local}


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        ids = effects.ID
        if build in effects.SOURCE_FIRST:
            ids = (ids[1], ids[0], *ids[2:])
        self.tags = declared.get(effects.TAGS, {})
        self.signatures = {
            fn: effects.signature(fn, slots, declared.get(effects.BASE + ":" + fn, {}))
            for fn, slots in ((UPDATE, UPDATE_SLOTS | dict(enumerate(ids))), (RECORD, RECORD_SLOTS))
        }

    def decode(self, rows):
        if not rows or self.build not in BUILDS:
            raise WireError("effect_update_build_or_rows")
        first = rows[0][1]
        group, h = first["group_path"], first["handle"]
        route = ROUTES.get((group, h))
        if not route or self.declared.get(group, {}).get(h) != route:
            raise WireError("effect_update_route")
        fn = route[0]
        args = effects.command_parameters(rows, self.signatures[fn], REQUIRED[fn])
        loc = group == LOCATION
        target = manager(first, self.registry, self.actors, "LocationalEffectManager" if loc else "EffectManager")
        wait = args["WaitOnReplicationActor"]
        guid = reference(wait["raw_bits"], wait["bit_count"], wait["value_i64"])
        if guid:
            raise WireError("effect_update_wait")

        def values(key):
            if key not in args:
                return {}
            head = payload.PAIR[key] + (3 if fn == UPDATE else 0)
            return tagged(self.tags, args[key], key, head, update=fn == UPDATE)

        floats, vectors, objects = (values(name) for name in ("FloatValues", "VectorValues", "ObjectValues"))
        if fn == UPDATE:
            details = _update(self.build, args, target, loc, floats, vectors, objects)
        else:
            details = _record(self.registry, args, target, floats, vectors, objects)
        return {**target, "function": fn, "wait_on_actor_net_guid": guid,
                "floats": floats, "vectors": vectors, "objects": objects, **details}
