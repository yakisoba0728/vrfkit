"""Identify component and gun-originated continuous effect commands.

The same effect manager can receive plays via two RPC signatures. A stop
names a full FEffectID on one manager. Repeated stops are retained.
"""
from __future__ import annotations

from functools import lru_cache, partial

import continuous_values as payload
from inventory_slots import BUILDS, LEGACY, reference
from movement_evidence import Actors
from wire_bits import WireError, check_typed_column, valid_window

BASE = "/Script/ShooterGame.EffectManagerComponent"
SUFFIX = "_ClassNetCache"
CNC = BASE + SUFFIX
PLAY = "MulticastPlayContinuousEffect"
CLIENT = PLAY + "FromClient"
STOP = "MulticastStopContinuousEffect"
CLIENT_ARGS = "/Script/ShooterGame.AresEquippable:" + CLIENT
TAGS = "NetworkGameplayTagNodeIndex"
PREFIX = "++Ares-Core+release-"
SOURCE_FIRST = LEGACY | {PREFIX + "12.04"}
INDEXED_SOURCE = SOURCE_FIRST | {PREFIX + n for n in (
    "12.05", "12.06", "12.07", "12.08", "12.09", "12.10", "12.11", "13.00")}
ROUTES = {PLAY: ((0,), 2600637629), CLIENT: ((1, 2), 77334205), STOP: ((2,), 3464519559)}
COORDINATES = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index", "group_path", "handle")
ID = (("EffectID", 2340855891), ("SourceID", 3091751246), ("bLocalEffect", 3706366729), ("bTransient", 2114604817))
BEFORE = {
    0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500),
    2: ("FloatValues", 1776347100), 6: ("VectorValues", 303434240), 10: ("ObjectValues", 2603685570),
    22: ("249", 747197698), 23: ("Translation", 2235276067), 24: ("Scale3D", 2983776962),
    25: ("AttachSocket", 3052996473),
}
INNER = {
    "ObjectValues": (("58", 1012937640), ("100", 2873024973)),
    "VectorValues": (("58", 359220249), ("59", 364538706)),
    "FloatValues": (("58", 2145146086), ("Float", 3654548506)),
}
AFTER = {
    30: ("ClientControllerThatTriggered", 176186666), 31: ("StartMovementTime", 2613419017),
    32: ("AllianceFilter", 2270825073),
}
REQUIRED = frozenset(key for key, _ in ID)
PLAY_REQUIRED = REQUIRED | {"EffectContainer", "WaitOnReplicationActor", "249", "Translation", "Scale3D"}
NEEDED = {PLAY: PLAY_REQUIRED, CLIENT: PLAY_REQUIRED | {"EffectManagerComponent", "ObjectValues", "AllianceFilter"},
          STOP: REQUIRED}
_PROJECTIONS = {
    **dict.fromkeys(("EffectContainer", "EffectManagerComponent", "ClientControllerThatTriggered",
                     "WaitOnReplicationActor", "EffectID", "AllianceFilter", "StopEffectType"), "value_i64"),
    **dict.fromkeys(("bLocalEffect", "bTransient"), "value_bool"),
    **dict.fromkeys(("StartMovementTime", "StopMovementTime"), "value_f64"),
    **dict.fromkeys(("AttachSocket", "SourceID", "248", "249", "Translation", "Scale3D", *INNER), "value_str"),
}


def _signature(build, fn, declared):
    """Map fully qualified field names to their argument slots, including optional ones."""
    ids = (ID[1], ID[0], *ID[2:]) if build in SOURCE_FIRST else ID
    if fn == STOP:
        slots = dict(enumerate(ids))
        slots.update({5: ("StopEffectType", 2591136279), 6: ("StopMovementTime", 244888268)})
    else:
        slots = BEFORE | dict(enumerate(ids, 26)) | AFTER
        if fn == CLIENT:
            slots = {i + 1: arg for i, arg in slots.items() if i not in (6, 25)}
            slots[0] = ("EffectManagerComponent", 1051633025)
    params = declared.get(CLIENT_ARGS if fn == CLIENT else BASE + ":" + fn, {})
    return signature(fn, slots, params)


def signature(fn, slots, params):
    """Only accept declared slots, including both members of each tagged array."""
    return {fn + "." + key: (i, key, crc) for i, (key, crc) in slots.items()
            if params.get(i) == (key, crc)
            and all(params.get(i + j) == entry for j, entry in enumerate(INNER.get(key, ()), 1))}


def _ref(row):
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def grouped(fields, build):
    """Split consecutive RPCs even when identical commands share one packet."""
    heads = {PLAY + ".EffectContainer", CLIENT + ".EffectManagerComponent",
             STOP + (".SourceID" if build in SOURCE_FIRST else ".EffectID")}
    return split_calls(fields, heads)


def split_calls(fields, heads):
    call = []
    previous = last = None
    for index, row in fields:
        name = row["field_name"] or ""
        fn = name.partition(".")[0]
        if call and (index != last + 1 or fn != previous or name in heads):
            yield call
            call = []
        call.append((index, row))
        previous, last = fn, index
    if call:
        yield call


def same_coordinates(row, first):
    for key in COORDINATES:
        if row[key] != first[key]:
            return False
    return True


def parameters(rows, sig, needed):
    start, first = rows[0]
    last, members = -1, {}
    for k, (ordinal, row) in enumerate(rows):
        entry = sig.get(row["field_name"])
        if (not entry or ordinal != start + k or not same_coordinates(row, first)
                or row["compatible_checksum"] != entry[2] or entry[0] <= last):
            raise WireError("effect_parameter")
        last, name, _ = entry
        members[name] = row
    if not needed <= members.keys():
        raise WireError("effect_missing_parameter")
    return members


def command_parameters(rows, sig, needed):
    """Verify overlays and cached windows for location and manager commands."""
    members = parameters(rows, sig, needed)
    for key, row in members.items():
        check_typed_column(row, _PROJECTIONS[key], "effect_projection")
        if key in INNER and not valid_window(row["raw_bits"], row["bit_count"]):
            raise WireError("invalid_window")
    return members


def container(registry, row):
    guid = _ref(row)
    name, package = class_package(registry, guid)
    return {"container_net_guid": guid, "container_path": name, "container_package": package}


def class_package(registry, guid):
    name, parent = registry.get(guid, (None, None))
    package, outer = registry.get(parent, (None, None))
    if (not guid & 1 or not parent or not parent & 1 or not name or not name.endswith("_C")
            or not package or not package.startswith("/Game/") or outer is not None
            or package.rsplit("/", 1)[-1].lower() != name[:-2].lower()):
        raise WireError("effect_container")
    return name, package


class Decoder:
    def __init__(self, build, declared, registry, actors: Actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.signatures = {fn: _signature(build, fn, declared) for fn in ROUTES}
        self._arrays = lru_cache(maxsize=4096)(partial(payload.values, dict(declared.get(TAGS, {}))))

    def _members(self, rows):
        if self.build not in BUILDS or not rows:
            raise WireError("effect_build_or_call")
        first = rows[0][1]
        group, slot = first["group_path"], first["handle"]
        fn = (first["field_name"] or "").partition(".")[0]
        if fn not in ROUTES:
            raise WireError("effect_route")
        handles, crc = ROUTES[fn]
        if (slot not in handles or (fn != CLIENT and group != CNC)
                or self.declared.get(group, {}).get(slot) != (fn, crc)):
            raise WireError("effect_function")
        return fn, command_parameters(rows, self.signatures[fn], NEEDED[fn])

    def _target(self, first, members, client):
        actor, obj = first["actor_net_guid"], first["object_net_guid"]
        opened = self.actors.at(actor, first)
        if not opened or opened["channel_index"] != first["channel_index"]:
            raise WireError("effect_actor")
        if client:
            if obj is not None or actor & 1 or opened["class_path"] + SUFFIX != first["group_path"]:
                raise WireError("effect_gun")
            obj = _ref(members["EffectManagerComponent"])
        label, target = self.registry.get(obj, (None, None))
        if (not obj or not target or label != "EffectManager" or obj % 2 != target % 2
                or (not client and target != actor)):
            raise WireError("effect_manager")
        owner = self.actors.at(target, first)
        if not owner or (client and (target & 1 or actor == target)):
            raise WireError("effect_target")
        return {"manager_net_guid": obj, "target_net_guid": target, "target_class": owner["class_path"],
                "target_open_ordinal": owner["physical_row_ordinal"], "rpc_open_ordinal": opened["physical_row_ordinal"]}

    def _play(self, first, members, client):
        def array(key):
            if key not in members:
                return {}
            row = members[key]
            # Do not expose the mutable cache entry to report consumers.
            return dict(self._arrays(key, client, row["raw_bits"], row["bit_count"], row["value_str"]))

        objects = array("ObjectValues")
        context = objects.get("FXC.EffectContext")
        path, outer = self.registry.get(context, (None, None))
        if client and (not context or path != "ReadyingState" or outer != first["actor_net_guid"]):
            raise WireError("effect_gun_context")
        return {**container(self.registry, members["EffectContainer"]), "context_net_guid": context, "context_path": path,
                "context_outer_net_guid": outer, "objects": objects, "floats": array("FloatValues"),
                "vectors": array("VectorValues"), "wait_on_actor_net_guid": _ref(members["WaitOnReplicationActor"]),
                "controller_net_guid": _ref(members["ClientControllerThatTriggered"])
                if "ClientControllerThatTriggered" in members else None,
                "alliance_filter": payload.small(members["AllianceFilter"], 3, "value_i64")
                if "AllianceFilter" in members else None,
                "attach_socket": payload.name(members["AttachSocket"]) if "AttachSocket" in members else None,
                "transform": {k: payload.transform(members[k]) for k in ("249", "Translation", "Scale3D")}}

    def decode(self, rows):
        fn, members = self._members(rows)
        first = rows[0][1]
        client = fn == CLIENT
        event = self._target(first, members, client)
        number = payload.scalar(members["EffectID"], "<q", "value_i64")
        if number <= 0:
            raise WireError("effect_id")
        code = None
        if "StopEffectType" in members:
            code = payload.small(members["StopEffectType"], 2, "value_i64")
            if code != 1:
                raise WireError("effect_stop_type")
        clock = members.get("StopMovementTime" if fn == STOP else "StartMovementTime")
        event.update(function=fn, effect_id=number,
                     source_id=payload.source(members["SourceID"], self.build in INDEXED_SOURCE),
                     local=bool(payload.small(members["bLocalEffect"], 1, "value_bool")),
                     transient=bool(payload.small(members["bTransient"], 1, "value_bool")),
                     stop_effect_type=code,
                     movement_time=payload.scalar(clock, "<f", "value_f64") if clock is not None else None)
        if fn != STOP:
            event.update(self._play(first, members, client))
        return event
