"""Independent damage witnesses for tagging and death force calls.

Keep all candidate invocations on the same victim and tick. Only the same
character reference, movement timestamp and life number qualify for a link.
A single tick can carry multiple hits and the force may arrive first.
"""
from __future__ import annotations

from collections import defaultdict

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import write_line
from continuous_values import scalar, small
from effect_links import witness
from inventory_slots import BUILDS, reference
from wire_bits import VALUE_COLUMNS, WireError, check_typed_column, iter_selected, same_coordinates, text_mask

BASE = "/Script/ShooterGame.DamageableComponent"
CNC = BASE + "_ClassNetCache"
POINT = "MulticastNotifyDamage_Point"
DIRECT = "MulticastNotifyDamage_Base"
CALLS = {DIRECT: (0, 3601293819), POINT: (1, 457657198)}
# Selected scalar and reference parameters, in wire order. DamageTaken
# starts each invocation. Only the Point route has a wall penetration flag.
KEYS = ("DamageTaken", "DamageDealt", "bDamageKilledTarget", "bAliveAfterDamage", "DamageCauser",
        "EquippableUsed", "EventInstigatorPawn", "Character", "NetTimestamp", "RespawnNumber",
        "VictimRespawnNumber", "bIsWallPenetration")
CHECKS = {
    DIRECT: (2316259323, 335244414, 1228896670, 1964615831, 2455349017, 3217918666,
             3295323353, 1975676705, 3459000585, 2991234449, 564281702),
    POINT: (373546733, 2411199848, 1627280815, 3523006155, 3250755477, 3290343956,
            2473927862, 3039481810, 2428555334, 3039845814, 3358662469, 269137466),
}
POSITIONS = ((0, 1, 2, 3, 5, 7, 15, 18, 19, 20, 22, 27),
             (0, 1, 2, 3, 5, 7, 15, 19, 20, 21, 23, 28),
             (0, 1, 2, 3, 5, 7, 16, 20, 21, 22, 24, 29))
LATE = {"13.10", "13.11", "china-13.11"}
MIDDLE = {"13.01", "13.02", "13.04", "13.05", "13.06", "13.08", "13.09"}
ID = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path", "handle")


def wanted(event):
    name = event.get("module_path", "")
    return event["kind"] == "apply" and (name.startswith("ForceModule_Tag_") or name == "DeathForceModule_C")


def check_column(row, expected):
    check_typed_column(row, expected, "damage_typed_column")


def read_scalar(row, key):
    """Shared scalar witnesses for complete and partial Damageable calls."""
    if key.startswith("b") or key == "DeathMontageEffectOverrideIsQueued":
        check_column(row, "value_bool")
        return bool(small(row, 1, "value_bool"))
    if key in ("DamageTaken", "DamageDealt", "NetTimestamp", "FalloffMultiplier", "HealTaken", "DecayApplied"):
        check_column(row, "value_f64")
        return scalar(row, "<f", "value_f64")
    check_column(row, "value_i64")
    if key in ("RespawnNumber", "VictimRespawnNumber", "LifeChangeEventIndex", "KillsForKiller", "KillsForVictim"):
        return scalar(row, "<i", "value_i64")
    if key == "RegionalDamage":
        return small(row, 8, "value_i64")
    value = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
    if key == "DamageIconOverride" and value:
        raise WireError("damage_icon")
    return value


def decode(rows, build, declared, guids, actors):
    version = build.removeprefix("++Ares-Core+release-")
    if build not in BUILDS or version in {"12.10", "12.11", "13.00"} or not rows:
        raise WireError("damage_scope")
    positions = POSITIONS[2 if version in LATE else 1 if version in MIDDLE else 0]
    _, first = rows[0]
    fn = (first["field_name"] or "").partition(".")[0]
    if fn not in CALLS or len(rows) != len(CHECKS[fn]):
        raise WireError("damage_parameters")
    slot, crc = CALLS[fn]
    if (first["group_path"] != CNC or first["handle"] != slot
            or declared.get(CNC, {}).get(slot) != (fn, crc)):
        raise WireError("damage_call")
    actor = first["actor_net_guid"]
    opening = actors.at(actor, first)
    label, owner = guids.get(first["object_net_guid"], (None, None))
    if (not opening or opening["channel_index"] != first["channel_index"]
            or owner != actor or label != "DamageHandlerComponent"):
        raise WireError("damage_actor")
    params = declared.get(BASE + ":" + fn, {})
    result, previous = {}, -1
    for (i, row), name, checksum, h in zip(rows, KEYS, CHECKS[fn], positions):
        if (i <= previous or not same_coordinates(row, first)
                or row["field_name"] != fn + "." + name or row["compatible_checksum"] != checksum
                or params.get(h) != (name, checksum)):
            raise WireError("damage_member")
        result[name] = read_scalar(row, name)
        previous = i
    return result


class Observations:
    def __init__(self):
        self.hits = defaultdict(list)

    def add(self, index, row, data):
        actor = row["actor_net_guid"]
        if data["Character"] == actor:
            self.hits[actor, row["time_ms"], data["NetTimestamp"], data["RespawnNumber"]].append(index)

    def at(self, point):
        event = point["event"]
        key = (point["identity"]["actor_net_guid"], point["time_ms"], event["net_timestamp"], event["respawn_number"])
        return self.hits.get(key, [])


def _calls(export, queries):
    keys = pa.array(sorted({(a << 32) | t for a, t in queries}), pa.uint64())
    names = pa.array([fn + "." + name for fn in CALLS for name in KEYS[:len(CHECKS[fn])]])

    def mask(batch):
        ids = pc.shift_left(pc.cast(batch.column("actor_net_guid"), pa.uint64()), 32)
        time = pc.add(ids, pc.cast(batch.column("time_ms"), pa.uint64()))
        return pc.and_(pc.is_in(time, keys), text_mask(batch, "field_name", pc.is_in, names))

    pending = []
    columns = [*ID, "field_name", "compatible_checksum", "raw_bits", "bit_count", *VALUE_COLUMNS]
    for i, row in iter_selected(export / "fields.parquet", columns, mask):
        if pending and row["field_name"].endswith(".DamageTaken"):
            yield pending
            pending = []
        pending.append((i, row))
    if pending:
        yield pending


def read(export, points, build, declared, guids, actors, file, counts, reasons):
    matches = Observations()
    queries = {(p["identity"]["actor_net_guid"], p["time_ms"]) for p in points if wanted(p["event"])}
    if not queries:
        return matches
    for rows in _calls(export, queries):
        counts["damage_calls"] += 1
        counts["damage_windows"] += len(rows)
        try:
            data = decode(rows, build, declared, guids, actors)
        except WireError as error:
            data, status = {}, str(error)
            reasons[status] += 1
            counts["rejected_damage"] += 1
        else:
            status = "decoded"
            first, row = rows[0]
            matches.add(first, row, data)
        members = [witness(r, i, data.get(r["field_name"].partition(".")[2])) for i, r in rows]
        write_line(file, {"status": status, "parameters": members})
    return matches
