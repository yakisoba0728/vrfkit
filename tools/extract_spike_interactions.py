#!/usr/bin/env python3
"""Derive spike_interactions.json from an export: every plant attempt and every
defuse attempt of the match, each with its outcome and duration.

**Plant attempts** come from the `Comp_BombEvents_C` RPCs. `BombPlantStartRPC`
opens an attempt; the next `BombPlantCancelRPC` closes it as `cancelled`, a
`BombPlantedRPC` closes it as `planted` (location, planter, and the site the
replicated `PlantedAtSite`/`PlantSite` values name, with the omitted enum
defaulting to site A; the `BombDestination` actor that played
`MulticastActivateBombSiteEffects` is matched on the same `time_ms` and exact
`(x, y, z)` for its location and path evidence only, never for its name's
letter). A start that is followed by another start with no cancel or plant
between them is `superseded`; one still open when the replay ends is
`open_at_end`. A cancel with no open start, or a plant with none, is counted
and kept (a plant keeps its own fields and a null start). A replicated site
value that differs from the destination name is counted, not used to name the
site or treated as a failure.

**Defuse attempts** come from `TimedBomb_C` property writes, replayed in packet
order per bomb actor: `BombDefuseState` 1 opens an attempt, 0 closes it as
`cancelled`, 2 as `completed` (a start while one is open `supersedes` it).
`CurrentDefuser` names the defuser (it follows the state write in the same
packet), `CurrentDefuseSection` writes (1 half, 2 full) are kept as written,
and `DefuseProgress` / `TimeRemainingToExplode` are reported as the raw numbers
the game wrote (first, last and max inside the attempt; the value last written
at or before the start and the end), with no unit assumed. The `Comp_BombEvents`
defuse RPCs are matched to the attempts independently (start and defused on the
same `time_ms` and defuser, stop on an attempt's end `time_ms`, checkpoints by
the attempt whose time span holds them); the agreements and every miss are
counted. A short cancelled attempt is what players call a tap or a fake; the
extractor reports duration and the sections written and does not label intent.

Rounds are the `roundStarted` events. A player is the `SpawnedCharacter` body of
`player_identity.py`; a reference that is no body has a null subject and is
counted (a build that gives every round a new pawn names only the first one:
5 of 9 planters on a 13.01 export).
"""

from __future__ import annotations

import bisect
import json
import math
import re
import struct
from collections import Counter, defaultdict
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import run_json_cli
from player_identity import load_player_bodies
from wire_bits import Bits, InputError, iter_selected, read_parquet, read_selected, string_codes, string_flags

SCHEMA_VERSION = 1
EVENTS_SUFFIX = "Comp_BombEvents_C_ClassNetCache"
DESTINATION_SUFFIX = "BombDestination_C_ClassNetCache"
TIMED_BOMB_SUFFIX = "TimedBomb.TimedBomb_C"
SITE_EFFECT = "MulticastActivateBombSiteEffects.BombLocation"
UNRESOLVED = "__vrfkit_unresolved"
SITE_NAME = re.compile(r"^BombDestination_([A-Z])")
SITE_LETTERS = {0: "A", 1: "B", 2: "C"}
RPC_PREFIXES = ("BombPlant", "BombDefuse")
PLANT_START, PLANT_CANCEL, PLANTED = "BombPlantStartRPC", "BombPlantCancelRPC", "BombPlantedRPC"
DEFUSE_START, DEFUSE_STOP = "BombDefuseStartRPC", "BombDefuseStopRPC"
DEFUSE_CHECKPOINT, DEFUSED = "BombDefuseCheckpointReachedRPC", "BombDefusedRPC"
#: RPC -> {member: kind}; a member outside it is counted, not read.
RPC_MEMBERS = {
    PLANT_START: {"Planter": "ref", "PlantSite": "enum"},
    PLANT_CANCEL: {"PlantSite": "enum"},
    PLANTED: {"BombPlanter": "ref", "PlantLocation": "vector", "PlantSite": "enum"},
    DEFUSE_START: {"Defuser": "ref"},
    DEFUSE_STOP: {},
    DEFUSE_CHECKPOINT: {"Defuser": "ref", "CheckpointNumber": "int", "Progress": "float"},
    DEFUSED: {"DefusingCharacter": "ref"},
}
BOMB_FIELDS = {"BombDefuseState": "enum", "CurrentDefuser": "ref", "CurrentDefuseSection": "int",
               "DefuseProgress": "float", "TimeRemainingToExplode": "float",
               "BombHasBeenDefused": "bool", "PlantedAtSite": "enum"}
_BOMB_FIELD_SET = frozenset(BOMB_FIELDS)
_SCALAR_TYPED_COLUMNS = {"float": "value_f64", "bool": "value_bool",
                         "int": "value_i64", "enum": "value_i64", "ref": "value_i64"}
_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path", "field_name",
            "bit_count", "raw_bits", "value_i64", "value_f64", "value_bool", "value_str"]
COUNT_KEYS = (
    "plant RPC calls", "defuse RPC calls", "bomb RPC calls sharing a packet",
    "bomb RPC unrecognised calls", "bomb RPC unrecognised members",
    "bomb RPC rows with an unresolved name",
    "bomb RPC object references read from raw bits", "bomb RPC rows without a usable value",
    "bomb RPC rows with a non-finite value",
    "TimedBomb object references read from raw bits",
    "vector rows read from raw bits", "vector rows with a non-finite value",
    "vector rows where typed and raw disagree",
    "plant starts superseded by another start", "plant cancels without an open start",
    "plants without an open start", "plants by another player than the open start",
    "plant attempts still open at the end", "plants without a site effect",
    "site effects not matched to a plant", "BombDestination GUIDs named two paths",
    "destination effects of an actor without a site name",
    "site letters named by more than one destination", "plants without a bomb actor",
    "plant site sources disagree", "BombDestination name disagrees with plant_site",
    "plant sites from default A",
    "TimedBomb rows without a usable value", "TimedBomb rows with a non-finite value",
    "defuse starts that superseded an open attempt",
    "defuse state 0 without an open attempt", "defuse state 2 without an open attempt",
    "defuse states of another value", "defusers written after the start",
    "defusers that changed within an attempt", "defuse attempts without a defuser",
    "BombHasBeenDefused outside an attempt", "defuse attempts still open at the end",
    "defuse starts also sent as an RPC", "defuse starts without an RPC",
    "defuse start RPCs without an attempt", "defuse completions also sent as an RPC",
    "defuse completions without an RPC", "defused RPCs without a completion",
    "defuse attempt ends also sent as a stop RPC", "defuse attempt ends without a stop RPC",
    "defuse stop RPCs without an attempt end", "defuse checkpoint RPCs matched to one attempt",
    "defuse checkpoint RPCs not matched to one attempt",
    "plant attempts without a player body", "defuse attempts without a player body",
    "attempts before the first round", "rows out of packet order",
)


def _round_starts(export: Path):
    """([start times], [round numbers]) from the roundStarted events, by time."""
    table = read_parquet(export / "events.parquet", columns=["group", "time1", "word0"])
    selected = table.filter(pc.and_(
        pc.fill_null(pc.equal(pc.cast(table.column("group"), pa.string()), "roundStarted"), False),
        pc.is_valid(table.column("word0"))))
    rows = sorted(zip(selected.column("time1").to_pylist(),
                      selected.column("word0").to_pylist()))
    return [t for t, _ in rows], [n for _, n in rows]


def _field_code(value):
    code = 0
    if value is None or value.startswith(UNRESOLVED) or value.startswith(RPC_PREFIXES):
        code |= 1
    if value == SITE_EFFECT:
        code |= 2
    if value in _BOMB_FIELD_SET:
        code |= 4
    return code


def _group_code(value):
    if value is None:
        return 0
    code = 0
    if value.endswith(EVENTS_SUFFIX):
        code |= 1
    if value.endswith(DESTINATION_SUFFIX):
        code |= 2
    if value.endswith(TIMED_BOMB_SUFFIX):
        code |= 4
    return code


def _mask(batch):
    fields = string_codes(batch.column("field_name"), _field_code)
    groups = string_codes(batch.column("group_path"), _group_code)
    return pc.not_equal(pc.bit_wise_and(fields, groups), pa.scalar(0, type=pa.int32()))


def _scalar(row, kind, counts, prefix):
    """The row's value: typed, else read from its raw bits (counted), else None."""
    typed = _SCALAR_TYPED_COLUMNS.get(kind, "value_i64")
    if row[typed] is not None:
        value = row[typed]
        if kind == "float" and not math.isfinite(value):
            counts[f"{prefix} rows with a non-finite value"] += 1
            return None
        return value
    width = row["bit_count"]
    try:
        bits = Bits(row["raw_bits"], width)
        if kind == "float" and width in (32, 64):
            value = struct.unpack("<f" if width == 32 else "<d", bits.take_bytes(width))[0]
            if not math.isfinite(value):
                counts[f"{prefix} rows with a non-finite value"] += 1
                return None
        elif kind == "int" and width == 32:
            value = bits.i32()
        elif kind in ("enum", "bool") and 0 < width <= 8:
            value = bits.read(width)
            value = bool(value) if kind == "bool" else value
        elif kind == "ref":
            value = bits.packed()
            if bits.remaining():
                raise InputError("object reference did not fill its window")
            counts[f"{prefix} object references read from raw bits"] += 1
            return value
        else:
            raise InputError("unreadable width")
    except (InputError, TypeError, struct.error):
        counts[f"{prefix} rows without a usable value"] += 1
        return None
    return value


def _vector(row, counts):
    """(x, y, z) of a 192-bit vector: the exporter's typed string, else three
    little-endian doubles from the raw bits; both, when present, must agree."""
    typed = raw = None
    if row["value_str"] is not None:
        try:
            parts = row["value_str"].strip("()").split(",")
            if len(parts) == 3:
                typed = tuple(float(v) for v in parts)
        except ValueError:
            typed = None
    if row["bit_count"] == 192 and row["raw_bits"] is not None and len(row["raw_bits"]) == 24:
        raw = struct.unpack("<3d", row["raw_bits"])
    if any(not math.isfinite(v) for v in (typed or ()) + (raw or ())):
        counts["vector rows with a non-finite value"] += 1
        return None
    if typed is not None and raw is not None and typed != raw:
        counts["vector rows where typed and raw disagree"] += 1
    if typed is None and raw is not None:
        counts["vector rows read from raw bits"] += 1
    return typed or raw


def _site_letters(export: Path, counts) -> dict:
    """{destination net GUID: (letter, path)} of every `BombDestination_<letter>` in net_guids."""
    table = read_selected(export / "net_guids.parquet", ["net_guid", "path"],
                          lambda b: string_flags(
                              b.column("path"),
                              lambda path: path is not None and path.startswith("BombDestination_")))
    out = {}
    for guid, path in zip(table["net_guid"], table["path"]):
        if guid in out and out[guid][1] != path:
            counts["BombDestination GUIDs named two paths"] += 1
            continue
        named = SITE_NAME.match(path)
        out.setdefault(guid, (named.group(1) if named else None, path))
    letters = defaultdict(set)
    for guid, (letter, _) in out.items():
        if letter:
            letters[letter].add(guid)
    counts["site letters named by more than one destination"] = sum(len(g) > 1 for g in letters.values())
    return out


def _bomb_spawns(export: Path) -> dict:
    """{TimedBomb actor: time_ms of its first open} from actors.parquet."""
    table = read_selected(export / "actors.parquet", ["actor_net_guid", "event", "time_ms", "class_path"],
                          lambda b: pc.and_(
                              string_flags(b.column("event"), lambda event: event == "open"),
                              string_flags(b.column("class_path"),
                                           lambda path: path is not None
                                           and path.endswith(TIMED_BOMB_SUFFIX))))
    spawns = {}
    for guid, time_ms in zip(table["actor_net_guid"], table["time_ms"]):
        spawns[guid] = min(time_ms, spawns.get(guid, time_ms))
    return spawns


def _new_defuse(time_ms, packet, bomb, defuser):
    return {"bomb_net_guid": bomb["guid"], "start_time_ms": time_ms, "start_packet_id": packet,
            "end_time_ms": None, "end_packet_id": None, "duration_ms": None, "outcome": None,
            "defuser_net_guid": defuser, "section_at_start": bomb["section"], "sections_written": [],
            "section_at_end": None, "checkpoint_numbers": [], "time_remaining_at_start": bomb["remaining"],
            "time_remaining_at_end": None, "progress_writes": 0, "progress_first": None,
            "progress_last": None, "progress_max": None, "bomb_has_been_defused": False}


def _close_defuse(attempt, bomb, time_ms, packet, outcome):
    attempt.update(end_time_ms=time_ms, end_packet_id=packet, outcome=outcome,
                   duration_ms=None if attempt["start_time_ms"] is None else time_ms - attempt["start_time_ms"],
                   section_at_end=bomb["section"], time_remaining_at_end=bomb["remaining"])


def build(export: Path) -> dict:
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    bodies = load_player_bodies(export, manifest).subjects
    subjects = sorted({p["subject"] for p in manifest.get("players", ()) if p.get("subject")})
    starts, round_numbers = _round_starts(export)

    calls, open_calls, effects = [], {}, []
    bombs = {}
    defuses = []
    planted_at_site = {}
    last_packet = -1
    for ordinal, row in iter_selected(export / "fields.parquet", _COLUMNS, _mask):
        packet, name, group = row["packet_id"], row["field_name"], row["group_path"]
        if packet < last_packet:
            counts["rows out of packet order"] += 1
        last_packet = max(last_packet, packet)
        if group.endswith(EVENTS_SUFFIX):
            _rpc_row(row, ordinal, calls, open_calls, counts)
        elif group.endswith(DESTINATION_SUFFIX):
            location = _vector(row, counts)
            effects.append({"time_ms": row["time_ms"], "packet_id": packet,
                            "destination_net_guid": row["actor_net_guid"], "location": location})
        else:
            _bomb_row(row, bombs, defuses, planted_at_site, counts)

    for bomb in bombs.values():
        if bomb["open"] is not None:
            counts["defuse attempts still open at the end"] += 1
            bomb["open"]["outcome"] = "open_at_end"
            bomb["open"]["section_at_end"] = bomb["section"]
            bomb["open"]["time_remaining_at_end"] = bomb["remaining"]
    sites = _site_letters(export, counts)
    plants = _plants(calls, effects, sites, _bomb_spawns(export), planted_at_site, counts)
    _match_defuse_rpcs(calls, defuses, counts)

    def place(record, guid):
        anchor = record["start_time_ms"] if record["start_time_ms"] is not None else record["end_time_ms"]
        record["subject"] = bodies.get(guid) if guid else None
        index = bisect.bisect_right(starts, anchor) - 1 if anchor is not None else -1
        counts["attempts before the first round"] += index < 0
        record["round_number"] = round_numbers[index] if index >= 0 else None

    for record in plants:
        place(record, record["bomb_planter_net_guid"] or record["planter_net_guid"])
        counts["plant attempts without a player body"] += record["subject"] is None
    for record in defuses:
        counts["defuse attempts without a defuser"] += record["defuser_net_guid"] is None
        place(record, record["defuser_net_guid"])
        counts["defuse attempts without a player body"] += record["subject"] is None
    plants.sort(key=lambda r: _order(r))
    defuses.sort(key=lambda r: _order(r))
    for i, record in enumerate(plants):
        record["plant_index"] = i
    for i, record in enumerate(defuses):
        record["defuse_index"] = i

    stray = sorted(set(counts) - set(COUNT_KEYS))
    if stray:  # a counter the summary would never print
        raise ValueError(f"counters missing from COUNT_KEYS: {stray}")
    return {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
            "plant_attempts": plants, "defuse_attempts": defuses,
            "players": _players(subjects, plants, defuses), "rounds": _rounds(plants, defuses),
            "summary": _summary(plants, defuses),
            "counts": {key: counts[key] for key in COUNT_KEYS}}


def _order(record):
    return (record["start_time_ms"] if record["start_time_ms"] is not None else record["end_time_ms"] or 0,
            record["start_packet_id"] if record["start_packet_id"] is not None
            else record["end_packet_id"] or 0)


def _rpc_row(row, ordinal, calls, open_calls, counts):
    """Group the rows of one RPC invocation: parameters of the same call share
    (actor, component, packet, time); a repeated parameter opens a new call."""
    field_name = row["field_name"]
    if field_name is None or field_name.startswith(UNRESOLVED):
        counts["bomb RPC rows with an unresolved name"] += 1
        return
    base, _, member = field_name.partition(".")
    if base not in RPC_MEMBERS:
        counts["bomb RPC unrecognised calls"] += 1
        return
    key = (row["actor_net_guid"], row["object_net_guid"], row["packet_id"], row["time_ms"])
    current = open_calls.get(base)
    if not member:
        # A bare function-name row is the exporter's raw fallback after a
        # truncated/unexplained RPC, or the whole row of a zero-parameter RPC.
        # Merge it into the current call instead of opening a duplicate.
        if current is not None and current["key"] == key and "" not in current["params"]:
            current["params"][""] = row
            return
        call = {"rpc": base, "order": ordinal, "time_ms": row["time_ms"],
                "packet_id": row["packet_id"], "params": {"": row}, "key": key}
        open_calls[base] = call
        calls.append(call)
        counts["plant RPC calls" if base.startswith("BombPlant") else "defuse RPC calls"] += 1
        return
    if member not in RPC_MEMBERS[base]:
        counts["bomb RPC unrecognised members"] += 1
        return
    if current is not None and current["key"] == key and member not in current["params"]:
        call = current
    else:
        if current is not None and current["key"] == key:
            counts["bomb RPC calls sharing a packet"] += 1
        call = {"rpc": base, "order": ordinal, "time_ms": row["time_ms"], "packet_id": row["packet_id"],
                "params": {}, "key": key}
        open_calls[base] = call
        calls.append(call)
        counts["plant RPC calls" if base.startswith("BombPlant") else "defuse RPC calls"] += 1
    kind = RPC_MEMBERS[base][member]
    call["params"][member] = (_vector(row, counts) if kind == "vector"
                              else _scalar(row, kind, counts, "bomb RPC"))


def _bomb_row(row, bombs, defuses, planted_at_site, counts):
    actor, name, packet, time_ms = (row["actor_net_guid"], row["field_name"], row["packet_id"],
                                    row["time_ms"])
    bomb = bombs.get(actor)
    if bomb is None:
        bomb = {"guid": actor, "open": None, "section": None, "remaining": None,
                "last_defuser": None, "orphan_completed": None}
        bombs[actor] = bomb
    value = _scalar(row, BOMB_FIELDS[name], counts, "TimedBomb")
    if value is None:
        if name == "PlantedAtSite":
            planted_at_site.setdefault(actor, []).append(None)
        return
    attempt = bomb["open"]
    if name == "BombDefuseState":
        bomb["orphan_completed"] = None
        if value == 1:
            if attempt is not None:
                counts["defuse starts that superseded an open attempt"] += 1
                _close_defuse(attempt, bomb, time_ms, packet, "superseded")
            defuser = bomb["last_defuser"][1] if bomb["last_defuser"] and bomb["last_defuser"][0] == packet \
                else None
            bomb["open"] = attempt = _new_defuse(time_ms, packet, bomb, defuser)
            defuses.append(attempt)
        elif value in (0, 2):
            if attempt is None:
                counts[f"defuse state {value} without an open attempt"] += 1
                if value == 2:  # a completion with no start keeps its own fields
                    defuser = bomb["last_defuser"][1] if bomb["last_defuser"] and bomb["last_defuser"][0] == packet \
                        else None
                    orphan = _new_defuse(None, None, bomb, defuser)
                    _close_defuse(orphan, bomb, time_ms, packet, "completed")
                    defuses.append(orphan)
                    bomb["orphan_completed"] = (packet, orphan)
            else:
                _close_defuse(attempt, bomb, time_ms, packet, "cancelled" if value == 0 else "completed")
                bomb["open"] = None
        else:
            counts["defuse states of another value"] += 1
    elif name == "CurrentDefuser":
        if value:
            bomb["last_defuser"] = (packet, value)
            orphan = bomb["orphan_completed"]
            if attempt is not None:
                if attempt["defuser_net_guid"] is None:
                    attempt["defuser_net_guid"] = value
                    counts["defusers written after the start"] += 1
                elif attempt["defuser_net_guid"] != value:
                    counts["defusers that changed within an attempt"] += 1
            elif orphan is not None and orphan[0] == packet:
                if orphan[1]["defuser_net_guid"] is None:
                    orphan[1]["defuser_net_guid"] = value
                elif orphan[1]["defuser_net_guid"] != value:
                    counts["defusers that changed within an attempt"] += 1
    elif name == "CurrentDefuseSection":
        bomb["section"] = value
        if attempt is not None:
            attempt["sections_written"].append(value)
    elif name == "DefuseProgress":
        if attempt is not None:
            attempt["progress_writes"] += 1
            attempt["progress_first"] = value if attempt["progress_first"] is None else attempt["progress_first"]
            attempt["progress_last"] = value
            attempt["progress_max"] = value if attempt["progress_max"] is None else max(attempt["progress_max"], value)
    elif name == "TimeRemainingToExplode":
        bomb["remaining"] = value
    elif name == "BombHasBeenDefused":
        if attempt is not None:
            attempt["bomb_has_been_defused"] = bool(value)
        else:
            counts["BombHasBeenDefused outside an attempt"] += 1
    else:  # PlantedAtSite
        planted_at_site.setdefault(actor, []).append(value)


def _plants(calls, effects, sites, spawns, planted_at_site, counts):
    """Plant attempts from the plant RPC calls in order, joined to the site effect
    and bomb actor of each plant."""
    plants, current = [], None

    def close(outcome, call):
        nonlocal current
        current.update(end_time_ms=call["time_ms"] if call else None,
                       end_packet_id=call["packet_id"] if call else None, outcome=outcome)
        if call and current["start_time_ms"] is not None:
            current["duration_ms"] = call["time_ms"] - current["start_time_ms"]
        current = None

    def blank():
        return {"start_time_ms": None, "start_packet_id": None, "end_time_ms": None,
                "end_packet_id": None, "duration_ms": None, "outcome": None, "planter_net_guid": None,
                "start_site_param": None, "end_site_param": None, "bomb_planter_net_guid": None,
                "plant_x": None, "plant_y": None, "plant_z": None, "plant_site_param": None,
                "site": None, "site_index": None, "destination_net_guid": None,
                "destination_path": None, "bomb_net_guid": None, "planted_at_site_property": None}

    for call in calls:
        if call["rpc"] not in (PLANT_START, PLANT_CANCEL, PLANTED):
            continue
        params = call["params"]
        if call["rpc"] == PLANT_START:
            if current is not None:
                counts["plant starts superseded by another start"] += 1
                close("superseded", call)
            current = blank()
            plants.append(current)
            current.update(start_time_ms=call["time_ms"], start_packet_id=call["packet_id"],
                           planter_net_guid=params.get("Planter"), start_site_param=params.get("PlantSite"))
        elif call["rpc"] == PLANT_CANCEL:
            if current is None:
                counts["plant cancels without an open start"] += 1
                continue
            current["end_site_param"] = params.get("PlantSite")
            close("cancelled", call)
        else:
            if current is None:
                counts["plants without an open start"] += 1
                current = blank()
                plants.append(current)
            elif (params.get("BombPlanter") and current["planter_net_guid"]
                  and params["BombPlanter"] != current["planter_net_guid"]):
                counts["plants by another player than the open start"] += 1
            location = params.get("PlantLocation") or (None, None, None)
            current.update(bomb_planter_net_guid=params.get("BombPlanter"), plant_x=location[0],
                           plant_y=location[1], plant_z=location[2],
                           plant_site_param=params.get("PlantSite"), end_site_param=params.get("PlantSite"))
            close("planted", call)
    if current is not None:
        counts["plant attempts still open at the end"] += 1
        current["outcome"] = "open_at_end"

    by_time = defaultdict(list)
    for effect in effects:
        by_time[effect["time_ms"]].append(effect)
    used = set()
    bomb_by_time = defaultdict(list)
    for guid, time_ms in sorted(spawns.items()):
        bomb_by_time[time_ms].append(guid)
    for plant in plants:
        if plant["outcome"] != "planted":
            continue
        location = (plant["plant_x"], plant["plant_y"], plant["plant_z"])
        match = [e for e in by_time.get(plant["end_time_ms"], ()) if e["location"] == location]
        letter = None
        if len(match) == 1:
            guid = match[0]["destination_net_guid"]
            used.add(id(match[0]))
            plant["destination_net_guid"] = guid
            letter, path = sites.get(guid, (None, None))
            plant["destination_path"] = path
            if letter is None:
                counts["destination effects of an actor without a site name"] += 1
        else:
            counts["plants without a site effect"] += 1
        spawned = bomb_by_time.get(plant["end_time_ms"], [])
        prop_values = planted_at_site.get(spawned[0], []) if len(spawned) == 1 else []
        prop_unusable = any(v is None for v in prop_values)
        usable_props = [v for v in prop_values if v is not None]
        if len(spawned) == 1:
            plant["bomb_net_guid"] = spawned[0]
            plant["planted_at_site_property"] = (
                usable_props[0] if len(usable_props) == 1 else None)
        else:
            counts["plants without a bomb actor"] += 1
        if len(usable_props) > 1:
            counts["plant site sources disagree"] += 1
        replicated = [v for v in (plant["planted_at_site_property"], plant["plant_site_param"])
                      if v is not None]
        if len(set(replicated)) > 1:
            counts["plant site sources disagree"] += 1
            plant["site_index"] = None
        elif len(usable_props) > 1:
            plant["site_index"] = None
        elif replicated:
            plant["site_index"] = replicated[0]
        elif prop_unusable:
            plant["site_index"] = None
        else:
            plant["site_index"] = 0
            counts["plant sites from default A"] += 1
        plant["site"] = SITE_LETTERS.get(plant["site_index"])
        if (letter is not None and plant["site"] is not None
                and letter != plant["site"]):
            counts["BombDestination name disagrees with plant_site"] += 1
    counts["site effects not matched to a plant"] = sum(id(e) not in used for e in effects)
    return plants


def _match_defuse_rpcs(calls, defuses, counts):
    """Match the `Comp_BombEvents` defuse RPCs to the attempts the TimedBomb
    writes built, on time and a shared non-null defuser; every miss on either
    side is counted."""
    rpc = defaultdict(list)
    for call in calls:
        rpc[call["rpc"]].append(call)

    def pairs(name, member):
        """How many calls of `name` there are per (time, member value)."""
        return Counter((c["time_ms"], c["params"].get(member)) for c in rpc[name])

    starts = pairs(DEFUSE_START, "Defuser")
    for attempt in defuses:
        if attempt["start_time_ms"] is None:
            continue
        key = (attempt["start_time_ms"], attempt["defuser_net_guid"])
        if attempt["defuser_net_guid"] and starts[key] > 0:
            starts[key] -= 1
            counts["defuse starts also sent as an RPC"] += 1
        else:
            counts["defuse starts without an RPC"] += 1
    counts["defuse start RPCs without an attempt"] = sum(starts.values())

    defused = pairs(DEFUSED, "DefusingCharacter")
    for attempt in defuses:
        if attempt["outcome"] != "completed":
            continue
        key = (attempt["end_time_ms"], attempt["defuser_net_guid"])
        if attempt["defuser_net_guid"] and defused[key] > 0:
            defused[key] -= 1
            counts["defuse completions also sent as an RPC"] += 1
        else:
            counts["defuse completions without an RPC"] += 1
    counts["defused RPCs without a completion"] = sum(defused.values())

    stops = pairs(DEFUSE_STOP, None)
    for attempt in defuses:
        if attempt["outcome"] not in ("cancelled", "completed"):
            continue
        end = (attempt["end_time_ms"], None)
        if stops[end] > 0:
            stops[end] -= 1
            counts["defuse attempt ends also sent as a stop RPC"] += 1
        else:
            counts["defuse attempt ends without a stop RPC"] += 1
    counts["defuse stop RPCs without an attempt end"] = sum(stops.values())

    for call in rpc[DEFUSE_CHECKPOINT]:
        defuser = call["params"].get("Defuser")
        held = [a for a in defuses if a["start_time_ms"] is not None
                and a["start_time_ms"] <= call["time_ms"]
                and (a["end_time_ms"] is None or call["time_ms"] <= a["end_time_ms"])
                and (defuser is None or a["defuser_net_guid"] in (None, defuser))]
        if len(held) == 1:
            held[0]["checkpoint_numbers"].append(call["params"].get("CheckpointNumber"))
            counts["defuse checkpoint RPCs matched to one attempt"] += 1
        else:
            counts["defuse checkpoint RPCs not matched to one attempt"] += 1


def outcomes(records, outcome) -> int:
    return sum(r["outcome"] == outcome for r in records)


def _players(subjects, plants, defuses) -> list:
    rows = []
    for subject in [*subjects, None]:
        mine_p = [p for p in plants if p["subject"] == subject]
        mine_d = [d for d in defuses if d["subject"] == subject]
        if subject is None and not (mine_p or mine_d):
            continue
        cancelled = [d for d in mine_d if d["outcome"] == "cancelled"]
        rows.append({
            "subject": subject, "plant_attempts": len(mine_p),
            "plants_planted": outcomes(mine_p, "planted"), "plants_cancelled": outcomes(mine_p, "cancelled"),
            "plants_superseded": outcomes(mine_p, "superseded"), "plants_open_at_end": outcomes(mine_p, "open_at_end"),
            "cancelled_plant_durations_ms": sorted(p["duration_ms"] for p in mine_p
                                                   if p["outcome"] == "cancelled" and p["duration_ms"] is not None),
            "defuse_attempts": len(mine_d), "defuses_completed": outcomes(mine_d, "completed"),
            "defuses_cancelled": len(cancelled), "defuses_superseded": outcomes(mine_d, "superseded"),
            "defuses_open_at_end": outcomes(mine_d, "open_at_end"),
            "cancelled_defuses_with_section_1": sum(1 in d["sections_written"] for d in cancelled),
            "cancelled_defuse_durations_ms": sorted(d["duration_ms"] for d in cancelled
                                                    if d["duration_ms"] is not None)})
    return rows


def _rounds(plants, defuses) -> list:
    table = defaultdict(lambda: Counter())
    for p in plants:
        table[p["round_number"]]["plant_attempts"] += 1
        table[p["round_number"]]["plants_planted"] += p["outcome"] == "planted"
    for d in defuses:
        table[d["round_number"]]["defuse_attempts"] += 1
        table[d["round_number"]]["defuses_completed"] += d["outcome"] == "completed"
    keys = ("plant_attempts", "plants_planted", "defuse_attempts", "defuses_completed")
    return [{"round_number": number, **{k: table[number][k] for k in keys}}
            for number in sorted(table, key=lambda n: (n is None, n or 0))]


def _summary(plants, defuses) -> dict:
    def tally(records, key):
        return dict(sorted(Counter(str(r[key]) if r[key] is not None else "null" for r in records).items()))

    return {"plant_attempts": len(plants), "defuse_attempts": len(defuses),
            "plant_outcomes": tally(plants, "outcome"), "defuse_outcomes": tally(defuses, "outcome"),
            "plants_by_site": tally([p for p in plants if p["outcome"] == "planted"], "site")}


def summarize(document: dict, out: Path):
    s = document["summary"]
    yield f"{s['plant_attempts']} plant attempt(s), {s['defuse_attempts']} defuse attempt(s)"
    for key, value in document["counts"].items():
        yield f"  {key}: {value}"
    yield f"  plant outcomes: {s['plant_outcomes']}"
    yield f"  defuse outcomes: {s['defuse_outcomes']}"
    yield f"  plants by site: {s['plants_by_site']}"
    plants, defuses = document["plant_attempts"], document["defuse_attempts"]
    yield "  non-null plants: " + ", ".join(
        f"{c} {sum(r[c] is not None for r in plants)}/{len(plants)}"
        for c in ("subject", "round_number", "duration_ms", "plant_x", "site", "bomb_net_guid"))
    yield "  non-null defuses: " + ", ".join(
        f"{c} {sum(r[c] is not None for r in defuses)}/{len(defuses)}"
        for c in ("subject", "round_number", "duration_ms", "defuser_net_guid", "progress_last"))
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)],
                        allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
