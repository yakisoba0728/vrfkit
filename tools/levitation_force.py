"""Match a zone's character list to the measured DOME force calls.

Read complete parameter runs with independent signature and wire checks.
An Apply has a requested duration. Only a unique observed Remove on the
same component closes it. A nearby death is separate event evidence.
"""
from __future__ import annotations

from collections import Counter, defaultdict
import math
import struct

import pyarrow as pa
import pyarrow.compute as pc

from effect_links import witness
from extract_gameplay_effects import COLUMNS
from inventory_slots import reference
from wire_bits import (VALUE_COLUMNS, WireError, check_typed_column, iter_selected,
                       read_parquet, same_number, text_mask, valid_window, vector_text_matches)

BASE = "/Script/ShooterGame.ForceModuleManagerComponent"
CNC = BASE + "_ClassNetCache"
APPLY = "NetMulticastApplyForceModule"
REMOVE = "NetMulticastRemoveForceModule"
PATHS = {CNC, BASE + ":" + APPLY, BASE + ":" + REMOVE}
MODULE = "ForceModule_Paprika_Levitate_DOME_C"
PACKAGE = "/Game/Characters/Paprika/S0/Ability_X/ForceModule_Paprika_Levitate_DOME"
PARAMS = (
    ("HandleNumber", 3336285386), ("ModuleType", 3263282135), ("Source", 1966913909),
    ("SourceLocation", 2621006269), ("Module", 739992589), ("Duration", 1815021954),
    ("Character", 1346692128), ("NetTimestamp", 259706372), ("RespawnNumber", 3960441757),
)
SIGNATURES = {APPLY: (1, 2950689375, PARAMS), REMOVE: (3, 482270440, PARAMS[:2])}


def _parameter(row, name):
    raw, width = row["raw_bits"], row["bit_count"]
    if name in ("Character", "Source", "Module"):
        guid = reference(raw, width)
        # Distinguish a different GUID from an equal value of the wrong type.
        if row["value_i64"] is not None and row["value_i64"] != guid:
            raise WireError("reference_disagreement")
        check_typed_column(row, "value_i64", "force_overlay")
        return guid
    if name == "SourceLocation":
        if not valid_window(raw, width, 192):
            raise WireError("force_vector_width")
        value = struct.unpack("<ddd", raw)
        if not all(math.isfinite(v) for v in value):
            raise WireError("force_vector")
        if row["value_str"] is not None and not vector_text_matches(row["value_str"], value):
            raise WireError("force_vector_text")
        check_typed_column(row, "value_str", "force_overlay")
        return value
    if name == "ModuleType":
        if not valid_window(raw, width, 3) or raw != b"\0":
            raise WireError("force_type")
        value = 0
    else:
        if not valid_window(raw, width, 32):
            raise WireError("force_scalar_width")
        fmt = {"HandleNumber": "<I", "RespawnNumber": "<i"}.get(name, "<f")
        value, = struct.unpack(fmt, raw)
        if not math.isfinite(value):
            raise WireError("force_scalar")
    column = "value_f64" if isinstance(value, float) else "value_i64"
    typed = row[column]
    if typed is not None and not same_number(value, typed):
        raise WireError("force_disagreement")
    check_typed_column(row, column, "force_overlay")
    return value


def _calls(export, actors):
    ids = pa.array(sorted(actors), pa.uint32())

    def select(b):
        return pc.and_(pc.is_in(b.column("actor_net_guid"), ids), text_mask(b, "group_path", pc.equal, CNC))

    columns = [*COLUMNS, *VALUE_COLUMNS]
    call, previous = [], None
    for ordinal, row in iter_selected(export / "fields.parquet", columns, select,
                                      probe_columns=["actor_net_guid", "group_path"]):
        function, _, name = (row["field_name"] or "").partition(".")
        if function not in SIGNATURES:
            continue
        if call and (function != previous or name == "HandleNumber" or ordinal != call[-1][0] + 1):
            yield previous, call
            call = []
        call.append((ordinal, row))
        previous = function
    if call:
        yield previous, call


def _decode(call, function, declared, guids, scene):
    slot, crc, signature = SIGNATURES[function]
    if not declared or declared.members.get(CNC, {}).get(slot) != (function, crc):
        raise WireError("force_function")
    parameters = declared.members.get(BASE + ":" + function, {})
    if len(call) != len(signature):
        raise WireError("force_parameters")
    first = call[0][1]
    actor, obj = first["actor_net_guid"], first["object_net_guid"]
    opened = scene.opening(actor)
    if (not opened or opened["channel_index"] != first["channel_index"]
            or not scene.live_class(actor, first).endswith("_PC_C")
            or guids.get(obj) != ("ForceModuleManager", actor)):
        raise WireError("force_component")
    result = {}
    for i, ((ordinal, row), (name, checksum)) in enumerate(zip(call, signature)):
        if (parameters.get(i) != (name, checksum) or row["field_name"] != function + "." + name
                or row["handle"] != slot or row["compatible_checksum"] != checksum
                or ordinal != call[0][0] + i
                or any(row[k] != first[k] for k in (
                    "time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index"))):
            raise WireError("force_member")
        result[name] = _parameter(row, name)
    return result


def _apply(rows, zone, declared, guids, scene):
    if len(rows) != 1:
        raise WireError("force_ambiguous")
    call, = rows
    data = _decode(call, APPLY, declared, guids, scene)
    first = call[0][1]
    array, = scene.series(zone["zone_net_guid"], "PlayerLevitatePositions")
    path, outer = guids.get(data["Module"], (None, None))
    if (path != MODULE or not data["Module"] % 2 or guids.get(outer, (None,))[0] != PACKAGE
            or data["Character"] != first["actor_net_guid"] or data["Source"] != zone["zone_net_guid"]
            or first["packet_id"] < zone["open"]["packet_id"] or first["packet_id"] >= array["packet_id"]
            or data["Duration"] != 4.0):
        raise WireError("force_target")
    # The spawn is rounded to tenths. This point is the zone center, not
    # the start or floor of the affected character.
    center = zone["open"]["position"]
    if any(x is None or not math.isfinite(x) or abs(x - y) > .06 for x, y in zip(center, data["SourceLocation"])):
        raise WireError("force_center")
    return data


def _record(windows, calls, data, status):
    for call in calls:
        for ordinal, row in call:
            name = row["field_name"].partition(".")[2]
            windows.append({**witness(row, ordinal, data.get(name)), "population": "fields",
                            "checkpoint_index": None, "checkpoint_id": None, "status": status})


def _handle(call):
    first = call[0][1]
    return first["actor_net_guid"], first["object_net_guid"], first["raw_bits"]


def attach(export, zones, scene, guids, declared, windows, counts):
    targets = defaultdict(list)
    for zone in zones:
        for player in zone["players"] or ():
            player["force"], player["force_status"] = None, "unreported"
            targets[player["character_net_guid"], zone["start_ms"]].append((zone, player))
    if not targets:
        return
    applies, removes, uses = defaultdict(list), defaultdict(list), Counter()
    for function, call in _calls(export, {actor for actor, _ in targets}):
        first = call[0][1]
        if function == APPLY:
            applies[first["actor_net_guid"], first["time_ms"]].append(call)
            uses[_handle(call)] += 1
        else:
            removes[_handle(call)].append(call)
    deaths = defaultdict(list)
    events = read_parquet(export / "events.parquet", columns=["group", "time1", "word1"])
    for ordinal, row in enumerate(events.to_pylist()):
        if row["group"] == "characterDeath":
            deaths[row["word1"]].append((ordinal, row["time1"]))

    for (actor, time), entries in targets.items():
        candidates = applies.get((actor, time))
        if not candidates:
            continue
        if len(entries) != 1:
            for _, player in entries:
                player["force_status"] = "unverified"
            _record(windows, candidates, {}, "force_target_ambiguous")
            continue
        (zone, player), = entries
        try:
            data = _apply(candidates, zone, declared, guids, scene)
        except WireError as error:
            player["force_status"] = "unverified"
            _record(windows, candidates, {}, str(error))
            continue
        call, = candidates
        _record(windows, candidates, data, "decoded")
        player["force_status"] = "verified"
        counts["force_applies"] += 1
        force = player["force"] = {
            "apply_row_ordinals": [i for i, _ in call], "remove_row_ordinals": [],
            "component_net_guid": call[0][1]["object_net_guid"], "handle_number": data["HandleNumber"],
            "module_net_guid": data["Module"], "source_location": data["SourceLocation"],
            "duration_seconds": data["Duration"], "respawn_number": data["RespawnNumber"],
            "net_timestamp": data["NetTimestamp"], "removed_at_ms": None, "observed_ms": None,
            "death_row_ordinals": [], "death_offsets_ms": []}
        key = _handle(call)
        # Even on a reused handle, emit each rejected window only once.
        endings = removes.pop(key, None)
        if not endings:
            continue
        try:
            if len(endings) != 1 or uses[key] != 1:
                raise WireError("force_remove_ambiguous")
            ending, = endings
            gone = _decode(ending, REMOVE, declared, guids, scene)
            at = ending[0][1]["time_ms"]
            if ending[0][0] <= call[-1][0] or at < time:
                raise WireError("force_remove_order")
        except WireError as error:
            _record(windows, endings, {}, str(error))
            continue
        _record(windows, endings, gone, "decoded")
        force.update(remove_row_ordinals=[i for i, _ in ending], removed_at_ms=at, observed_ms=at - time)
        for ordinal, t in deaths[actor]:
            if abs(t - at) <= 50:
                force["death_row_ordinals"].append(ordinal)
                force["death_offsets_ms"].append(t - at)
        counts["force_removals"] += 1
        counts["force_deaths_within_50"] += bool(force["death_offsets_ms"])
