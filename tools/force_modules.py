"""Read a force manager's complete RPCs and two different nested arrays.

The ModuleType in a predicted record is a class reference. The namesake
in a force handle is a three-bit value. Only the latter joins RPCs.
"""
from __future__ import annotations

import math
import struct

from continuous_values import scalar, small, transform
from inventory_slots import BUILDS, reference
from levitation_force import APPLY, BASE, CNC, REMOVE, SIGNATURES
from wire_bits import ExactBits, MAX_ELEMENTS, WireError, check_typed_column, same_coordinates

CLEAN = "NetMulticastEnforceEndOfLifeCleanup"
ACTIVE = "AuthActivePredictedForceModules"
CLEANED = "ModulesCleanedUpByServer"
CLEANUP = CLEAN + "." + CLEANED
PATHS = {BASE, CNC, *(BASE + ":" + fn for fn in (APPLY, REMOVE, CLEAN))}
IDENTITY = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path", "handle")
PREDICTED = {
    2: (ACTIVE, 888626701), 3: ("Source", 2427081626), 4: ("ModuleType", 2309649446),
    5: ("ModuleDuration", 154958707), 6: ("Character", 3957230133),
    7: ("NetTimestamp", 315767848), 8: ("RespawnNumber", 3044239005), 9: ("ContextActor", 2789513857),
}
CLEARED = {0: (CLEANED, 3644336026), 1: ("HandleNumber", 1457545067), 2: ("ModuleType", 2697682273)}
OPTIONAL = {"Source", "Duration", "ContextActor"}
ROPE = "ForceModule_RopeAscender_C"
ZIPLINE = "ForceModule_AutoZipline_C"
# Measured source names under the corresponding map's PersistentLevel.
SOURCES = {
    "Bonsai": {"4", "5", "6", "7", "8", "9", "10"},
    "Canyon": {"2", "3", "_Auto_3", "_Auto3_1"},
    "Foxtrot": {"12", "16"},
    "Infinity": {"2_3", "4", "5_0", "6"},
    "Jam": {"2"},
    "Plummet": {"2_0"},
    "Port": {"7", "12", "14", "15", "16"},
}


def grouped(fields):
    """Split at array rows, starts and physical discontinuities, including within one packet."""
    pending = []
    for ordinal, row in fields:
        name = row["field_name"] or ""
        single = row["group_path"] == BASE or name == CLEANUP
        if pending and (single or ordinal != pending[-1][0] + 1 or name.endswith(".HandleNumber")):
            yield pending
            pending = []
        if single:
            yield [(ordinal, row)]
        else:
            pending.append((ordinal, row))
    if pending:
        yield pending


def _module(guid, guids):
    name, outer = guids.get(guid, (None, None))
    package, parent = guids.get(outer, (None, None))
    if (not guid & 1 or not outer or not outer & 1 or parent is not None
            or not name or not name.endswith("_C") or not package or not package.startswith("/Game/")
            or name[:-2].lower() != package.rsplit("/", 1)[-1].lower()):
        raise WireError("force_module_class")
    return {"module_net_guid": guid, "module_path": name, "module_package": package}


def _rope(source, guid, guids):
    module = _module(guid, guids)
    path, level = guids.get(source, (None, None))
    root, world = guids.get(level, (None, None))
    name, package = guids.get(world, (None, None))
    full, parent = guids.get(package, (None, None))
    if (not all(g and g & 1 for g in (source, level, world, package)) or parent is not None
            or not path or not path.startswith("BP_RopeAscender") or root != "PersistentLevel"
            or not name or not name.endswith("_Gameplay")):
        raise WireError("force_source")
    base = name.removesuffix("_Gameplay")
    suffix = path.removeprefix("BP_RopeAscender")
    expected = ZIPLINE if suffix.startswith("_Auto") else ROPE
    if (suffix not in SOURCES.get(base, ()) or full != f"/Game/Maps/{base}/{name}"
            or module["module_path"] != expected
            or module["module_package"] != "/Game/Blueprints/Environment/" + expected[:-2]):
        raise WireError("force_source_level")
    return {**module, "source_net_guid": source, "source_path": path, "level": name, "level_package": full}


def _leaf(bits, handle):
    if bits.packed() != handle + 1:
        raise WireError("force_array_member")
    part = bits.take(bits.packed())
    if handle == 1:
        value = part.read(32)
    elif handle == 2:
        value = part.read(3)
    elif handle in (5, 7):
        value, = struct.unpack("<f", part.take_bytes(32))
        if not math.isfinite(value):
            raise WireError("force_nonfinite")
    elif handle == 8:
        value = part.i32()
    else:
        value = part.packed()
    part.finish()
    return value


def _array(row, guids, predicted):
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    if bits.end % 8 and bits.raw[-1] >> (bits.end % 8):
        raise WireError("force_padding")
    count = bits.packed()
    if predicted:
        if count > 1:
            raise WireError("force_predicted_length")
    elif not 1 <= count <= MAX_ELEMENTS or 83 * count + 8 > bits.remaining():
        raise WireError("force_cleanup_length")
    records, seen = [], set()
    for i in range(count):
        if bits.packed() != i + 1:
            raise WireError("force_array_index")
        if predicted:
            src, mod, duration, actor, stamp, life, context = (_leaf(bits, h) for h in range(3, 10))
            if (actor != row["actor_net_guid"] or duration or context or stamp <= 0
                    or not (stamp * 128).is_integer() or life < 0):
                raise WireError("force_predicted_values")
            records.append({**_rope(src, mod, guids), "duration_seconds": duration, "character_net_guid": actor,
                            "net_timestamp": stamp, "respawn_number": life, "context_actor_net_guid": context})
        else:
            handle, kind = _leaf(bits, 1), _leaf(bits, 2)
            if not handle or handle in seen or kind > 3:
                raise WireError("force_cleanup_handle")
            seen.add(handle)
            records.append({"handle_number": handle, "module_type": kind})
        if bits.packed():
            raise WireError("force_array_extra_member")
    if bits.packed():
        raise WireError("force_array_extra_element")
    bits.finish()
    return records


def _records(rows, declared, guids, predicted):
    first = rows[0][1]
    check_typed_column(first, None, "force_overlay")
    group = BASE if predicted else BASE + ":" + CLEAN
    fields = PREDICTED if predicted else CLEARED
    key, crc = (ACTIVE, PREDICTED[2][1]) if predicted else (CLEANUP, CLEARED[0][1])
    if (len(rows) != 1 or first["field_name"] != key or first["handle"] != 2
            or first["compatible_checksum"] != crc or first["group_path"] != (BASE if predicted else CNC)
            or (not predicted and declared.members.get(CNC, {}).get(2) != (CLEAN, 2899835460))
            or any(declared.members.get(group, {}).get(h) != spec for h, spec in fields.items())):
        raise WireError("force_array_declaration")
    if "checkpoint_index" in first and (not predicted or declared.slots.get(BASE) != 12):
        raise WireError("force_snapshot")
    return {"kind": "predicted" if predicted else "cleanup", "records": _array(first, guids, predicted)}


def _parameter(name, row):
    column = ("value_str" if name == "SourceLocation" else
              "value_f64" if name in ("Duration", "NetTimestamp") else "value_i64")
    check_typed_column(row, column, "force_overlay")
    if name in ("Character", "Source", "ContextActor", "Module"):
        return reference(row["raw_bits"], row["bit_count"], row["value_i64"])
    if name == "SourceLocation":
        return transform(row)
    if name == "ModuleType":
        return small(row, 3, "value_i64")
    if name in ("Duration", "NetTimestamp"):
        return scalar(row, "<f", "value_f64")
    return scalar(row, "<I" if name == "HandleNumber" else "<i", "value_i64")


def _rpc(rows, declared, guids):
    start, first = rows[0]
    fn = (first["field_name"] or "").partition(".")[0]
    if fn not in SIGNATURES or first["group_path"] != CNC or "checkpoint_index" in first:
        raise WireError("force_route")
    slot, crc, signature = SIGNATURES[fn]
    if first["handle"] != slot or declared.members.get(CNC, {}).get(slot) != (fn, crc):
        raise WireError("force_call")
    if fn == APPLY:
        signature = (*signature, ("ContextActor", 2032464971))
    params = declared.members.get(BASE + ":" + fn, {})
    expected = {key: (h, check) for h, (key, check) in enumerate(signature)}
    values, last = {}, -1
    for i, (ordinal, row) in enumerate(rows):
        role, _, key = (row["field_name"] or "").partition(".")
        h, check = expected.get(key, (-1, None))
        if (ordinal != start + i or not same_coordinates(row, first)
                or role != fn or h <= last or params.get(h) != (key, check)
                or row["compatible_checksum"] != check):
            raise WireError("force_parameter")
        last = h
        values[key] = _parameter(key, row)
    if expected.keys() - values.keys() - OPTIONAL:
        raise WireError("force_missing_parameter")
    handle, kind = values["HandleNumber"], values["ModuleType"]
    if not handle or kind not in ((0, 2) if fn == APPLY else (0, 1, 2)):
        raise WireError("force_handle")
    event = {"kind": "apply" if fn == APPLY else "remove", "handle_number": handle, "module_type": kind}
    if fn == APPLY:
        if values["Character"] != first["actor_net_guid"] or values["RespawnNumber"] < 0:
            raise WireError("force_character")
        event.update(**_module(values["Module"], guids), character_net_guid=values["Character"],
                     source_net_guid=values.get("Source"), source_location=values["SourceLocation"],
                     duration_seconds=values.get("Duration"), net_timestamp=values["NetTimestamp"],
                     respawn_number=values["RespawnNumber"], context_actor_net_guid=values.get("ContextActor"))
    return event


def decode(rows, build, declared, guids, actors):
    if build not in BUILDS or not rows or not declared:
        raise WireError("force_scope")
    first = rows[0][1]
    if not same_coordinates(first, first):
        raise WireError("force_component")
    actor, obj = first["actor_net_guid"], first["object_net_guid"]
    opening = actors.at(actor, first)
    if (not actor or actor & 1 or not obj or obj & 1 or not opening
            or opening["channel_index"] != first["channel_index"]
            or guids.get(obj) != ("ForceModuleManager", actor)):
        raise WireError("force_component")
    if first["group_path"] == BASE:
        if not opening["class_path"].endswith("_PC_C"):
            raise WireError("force_rope_character")
        result = _records(rows, declared, guids, True)
    elif first["field_name"] == CLEANUP:
        result = _records(rows, declared, guids, False)
    else:
        result = _rpc(rows, declared, guids)
    return {**result, "actor_open_ordinal": opening["physical_row_ordinal"], "actor_class": opening["class_path"]}
