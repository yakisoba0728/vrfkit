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
site or treated as a failure. Site A is never assumed for a plant call the
exporter cut short (a bare `BombPlantedRPC` row, counted) or whose `PlantSite`
could not be read: the site is then null unless a replicated value names it.

**Defuse attempts** come from `TimedBomb_C` property writes, replayed in packet
order per bomb actor: `BombDefuseState` 1 opens an attempt, 0 closes it as
`cancelled`, 2 as `completed` (a start while one is open `supersedes` it). One
with no closing write ends at the bomb actor's close as `bomb_closed` (the
spike exploded mid-defuse) and is `open_at_end` only when the actor never closes.
A stop followed by a restart in one frame can leave the state unchanged.
Split only when the same component and defuser identify one open attempt
and its bomb writes progress afterwards, without another state write.
`CurrentDefuser` names the defuser (it follows the state write in the same
packet). A completion's packet also writes the final `DefuseProgress` and
section 2 after the state (24 of 24 completions), so both belong to the attempt;
a cancel's packet writes the reset to the checkpoint, which does not.
`CurrentDefuseSection` writes (1 half, 2 full) are kept as written, and
`DefuseProgress` / `TimeRemainingToExplode` are reported as the raw numbers the
game wrote (first, last and max inside the attempt; the value last written at
or before the start and the end), with no unit assumed. The `Comp_BombEvents`
defuse RPCs are matched to the resulting attempts (start and defused on the
same `time_ms` and defuser, stop on an attempt's end `time_ms`, checkpoints by
the attempt whose time span holds them); the agreements and every miss are
counted. A short cancelled attempt is what players call a tap or a fake; the
extractor reports duration and the sections written and does not label intent.

Rounds are the `roundStarted` events. A player is the `SpawnedCharacter` body of
`player_identity.py`. A planter that is no body, such as Gekko's Wingman
(Pawn_Aggrobot_SeekerNade_C), is asked for its own `Instigator` as of the plant:
a body there takes the credit and the actor's class is `via_proxy_class`, as in
`extract_spike_carrier.py`. Any other reference that is no body has a null
subject and is counted.
"""

from __future__ import annotations

import bisect
import math
import re
import struct
from collections import Counter, defaultdict
from itertools import groupby
from operator import itemgetter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import load_manifest, run_json_cli
from domain_report import closed_counts
from export_scan import read_round_starts
from player_identity import load_player_bodies
from wire_bits import (Bits, InputError, iter_selected, read_selected, string_codes,
                       string_flags, vector_double)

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
    "truncated BombPlantedRPC calls",
    "TimedBomb rows without a usable value", "TimedBomb rows with a non-finite value",
    "defuse starts that superseded an open attempt", "defuse restarts recovered from paired RPCs",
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
    "plant attempts credited through a proxy Instigator",
    "Instigator object references read from raw bits", "Instigator rows without a usable value",
    "defuse attempts ended by the bomb actor closing",
)
#: Sorts after every packet-order position of its own (time_ms, packet_id).
_END_OF_PACKET = float("inf")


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
    bomb = pc.not_equal(pc.bit_wise_and(fields, groups), pa.scalar(0, type=pa.int32()))
    instigator = pc.and_(
        string_flags(batch.column("field_name"), lambda name: name == "Instigator"),
        pc.is_null(batch.column("object_net_guid")))
    return pc.or_(bomb, instigator)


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
    point, status = vector_double(row["value_str"], row["raw_bits"], row["bit_count"])
    if status == "nonfinite":
        counts["vector rows with a non-finite value"] += 1
    elif status == "disagree":
        counts["vector rows where typed and raw disagree"] += 1
    elif status == "raw":
        counts["vector rows read from raw bits"] += 1
    return point


def _site_letters(export: Path, counts) -> dict:
    """{destination net GUID: (letter, path)} of every `BombDestination_<letter>` in net_guids."""
    table = read_selected(export / "net_guids.parquet", ["net_guid", "path"],
                          lambda b: string_flags(
                              b.column("path"),
                              lambda path: path is not None and path.startswith("BombDestination_")),
                          u32_keys=("net_guid",))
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
                                           and path.endswith(TIMED_BOMB_SUFFIX))),
                          u32_keys=("actor_net_guid", "time_ms"))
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


def _scan(export: Path, counts: Counter) -> tuple:
    """`(calls, effects, bombs, defuses, planted_at_site, instigators)` of fields.parquet."""
    calls, open_calls, effects = [], {}, []
    bombs, defuses, planted_at_site = {}, [], {}
    instigators = defaultdict(list)  # actor -> [(position, row)]
    last_packet = -1
    rows = iter_selected(export / "fields.parquet", _COLUMNS, _mask)
    for time_ms, frame in groupby(rows, key=lambda item: item[1]["time_ms"]):
        first_call, writes = len(calls), []
        for ordinal, row in frame:
            packet, name, group = row["packet_id"], row["field_name"], row["group_path"]
            if packet < last_packet:
                counts["rows out of packet order"] += 1
            last_packet = max(last_packet, packet)
            if name == "Instigator":
                instigators[row["actor_net_guid"]].append(((time_ms, packet, ordinal), row))
            elif group.endswith(EVENTS_SUFFIX):
                _rpc_row(row, ordinal, calls, open_calls, counts)
            elif group.endswith(DESTINATION_SUFFIX):
                location = _vector(row, counts)
                effects.append({"time_ms": time_ms, "packet_id": packet,
                                "destination_net_guid": row["actor_net_guid"], "location": location})
            else:
                writes.append((ordinal, row))
        if first_call < len(calls):
            _restart(calls[first_call:], writes, bombs, defuses, counts)
        for _, row in writes:
            _bomb_row(row, bombs, defuses, planted_at_site, counts)
    return calls, effects, bombs, defuses, planted_at_site, instigators


def _actor_events(export: Path, guids) -> dict:
    """{actor: [(position, event, class_path)]} of the opens and closes of `guids`,
    in order. An export without actors `packet_id` puts a close after its whole
    millisecond and an open before it."""
    if not guids:
        return {}
    path = export / "actors.parquet"
    with pq.ParquetFile(path, pre_buffer=False) as source:
        packets = "packet_id" in source.schema_arrow.names
    columns = ["actor_net_guid", "event", "time_ms", "class_path", *(["packet_id"] if packets else [])]
    wanted = pa.array(sorted(guids), pa.uint32())
    table = read_selected(path, columns,
                          lambda b: pc.is_in(b.column("actor_net_guid"), value_set=wanted),
                          u32_keys=("actor_net_guid", "time_ms"))
    events = defaultdict(list)
    for guid, event, time_ms, class_path, packet in zip(
            table["actor_net_guid"], table["event"], table["time_ms"], table["class_path"],
            table.get("packet_id", [None] * len(table["event"]))):
        if event not in ("open", "close"):
            continue
        if packet is None:
            packet = -1 if event == "open" else _END_OF_PACKET
        events[guid].append(((time_ms, packet), event, class_path))
    for history in events.values():
        history.sort(key=itemgetter(0))
    return events


def _proxy_body(guid, at: tuple, writes: list, events: list, bodies: dict, counts: Counter):
    """`(body, class leaf)` when `guid`'s `Instigator` as of `at` = (time_ms,
    packet_id) is a player body, else None. A close or a new open of the actor
    clears what an earlier write said."""
    history = [(position, row) for position, row in writes]
    history += [((*position, -1 if event == "open" else _END_OF_PACKET), None)
                for position, event, _ in events]
    history.sort(key=itemgetter(0))
    held = bisect.bisect_left(history, (*at, _END_OF_PACKET), key=itemgetter(0))
    row = history[held - 1][1] if held else None
    if row is None:
        return None
    source = _scalar(row, "ref", counts, "Instigator")
    if source not in bodies:
        return None
    path = next((path for _, _, path in events if path), None)
    return source, path.rsplit("/", 1)[-1] if path else None


def _close_open_defuses(bombs: dict, events: dict, counts: Counter) -> None:
    """End each attempt no state write closed: at its bomb actor's close, else open."""
    for bomb in bombs.values():
        attempt = bomb["open"]
        if attempt is None:
            continue
        start = attempt["start_time_ms"], attempt["start_packet_id"]
        closes = [position for position, event, _ in events.get(bomb["guid"], ())
                  if event == "close" and position >= start]
        if closes:
            time_ms, packet = closes[0]
            counts["defuse attempts ended by the bomb actor closing"] += 1
            _close_defuse(attempt, bomb, time_ms, None if packet == _END_OF_PACKET else packet,
                          "bomb_closed")
        else:
            counts["defuse attempts still open at the end"] += 1
            attempt.update(outcome="open_at_end", section_at_end=bomb["section"],
                           time_remaining_at_end=bomb["remaining"])


def _planter(record):
    return record["bomb_planter_net_guid"] or record["planter_net_guid"]


def _anchor(record, what: str):
    """The record's start `time_ms` or `packet_id`, or its end one when it has no start."""
    return record[f"start_{what}"] if record[f"start_{what}"] is not None else record[f"end_{what}"]


def _attribute(plants: list, export: Path, instigators: dict, bodies: dict, counts: Counter) -> None:
    """Set each plant's `subject` and `via_proxy_class`."""
    proxies = {guid for guid in map(_planter, plants) if guid and guid not in bodies}
    events = _actor_events(export, proxies & instigators.keys())
    for record in plants:
        guid, via = _planter(record), None
        if guid in proxies and guid in instigators:
            at = _anchor(record, "time_ms"), _anchor(record, "packet_id")
            found = _proxy_body(guid, at, instigators[guid], events.get(guid, []), bodies, counts)
            if found:
                guid, via = found
                counts["plant attempts credited through a proxy Instigator"] += 1
        record["subject"] = bodies.get(guid) if guid else None
        record["via_proxy_class"] = via
        counts["plant attempts without a player body"] += record["subject"] is None


def _place(record: dict, starts: list, round_numbers: list, counts: Counter) -> None:
    anchor = _anchor(record, "time_ms")
    index = bisect.bisect_right(starts, anchor) - 1 if anchor is not None else -1
    counts["attempts before the first round"] += index < 0
    record["round_number"] = round_numbers[index] if index >= 0 else None


def build(export: Path) -> dict:
    manifest = load_manifest(export)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    bodies = load_player_bodies(export, manifest).subjects
    subjects = sorted({p["subject"] for p in manifest.get("players", ()) if p.get("subject")})
    starts, round_numbers = read_round_starts(export)

    calls, effects, bombs, defuses, planted_at_site, instigators = _scan(export, counts)
    open_bombs = {guid for guid, bomb in bombs.items() if bomb["open"] is not None}
    _close_open_defuses(bombs, _actor_events(export, open_bombs), counts)
    sites = _site_letters(export, counts)
    plants = _plants(calls, effects, sites, _bomb_spawns(export), planted_at_site, counts)
    _match_defuse_rpcs(calls, defuses, counts)

    _attribute(plants, export, instigators, bodies, counts)
    for record in defuses:
        counts["defuse attempts without a defuser"] += record["defuser_net_guid"] is None
        record["subject"] = (bodies.get(record["defuser_net_guid"])
                             if record["defuser_net_guid"] else None)
        counts["defuse attempts without a player body"] += record["subject"] is None
    for record in (*plants, *defuses):
        _place(record, starts, round_numbers, counts)
    plants.sort(key=_order)
    defuses.sort(key=_order)
    for i, record in enumerate(plants):
        record["plant_index"] = i
    for i, record in enumerate(defuses):
        record["defuse_index"] = i

    return {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
            "plant_attempts": plants, "defuse_attempts": defuses,
            "players": _players(subjects, plants, defuses), "rounds": _rounds(plants, defuses),
            "summary": _summary(plants, defuses),
            "counts": closed_counts(counts, COUNT_KEYS)}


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


def _restart(calls, writes, bombs, defuses, counts):
    """Recover 1 -> 1 transitions only with unambiguous same-frame evidence."""
    if [c["rpc"] for c in calls] != [DEFUSE_STOP, DEFUSE_START] or not writes:
        return
    stop, start = calls
    who = start["params"].get("Defuser")
    if (not who or not all(start["key"][:2]) or stop["key"][:2] != start["key"][:2]
            or stop["packet_id"] > start["packet_id"] or start["order"] >= writes[0][0]
            or start["packet_id"] > writes[0][1]["packet_id"]):
        return
    # Actor closes are joined after this scan. An earlier bomb may still
    # have a pending attempt, so require a unique bomb in this frame.
    bomb = bombs.get(writes[0][1]["actor_net_guid"])
    if not bomb or not bomb["open"] or bomb["open"]["defuser_net_guid"] != who:
        return
    time = start["time_ms"]
    if (bomb["open"]["start_time_ms"] >= time
            or any(row["actor_net_guid"] != bomb["guid"] for _, row in writes)
            or {row["field_name"] for _, row in writes} - {"TimeRemainingToExplode", "DefuseProgress"}
            or not any(row["field_name"] == "DefuseProgress" for _, row in writes)):
        return
    _close_defuse(bomb["open"], bomb, time, stop["packet_id"], "cancelled")
    bomb["open"] = _new_defuse(time, start["packet_id"], bomb, who)
    defuses.append(bomb["open"])
    counts["defuse restarts recovered from paired RPCs"] += 1


def _bomb_row(row, bombs, defuses, planted_at_site, counts):
    actor, name, packet = row["actor_net_guid"], row["field_name"], row["packet_id"]
    bomb = bombs.get(actor)
    if bomb is None:
        bomb = {"guid": actor, "open": None, "section": None, "remaining": None,
                "last_defuser": None, "completed": None}
        bombs[actor] = bomb
    value = _scalar(row, BOMB_FIELDS[name], counts, "TimedBomb")
    if value is None:
        if name == "PlantedAtSite":
            planted_at_site.setdefault(actor, []).append(None)
        return
    attempt = bomb["open"]
    completed = bomb["completed"]
    if attempt is None and completed is not None and completed[0] == packet:
        attempt = completed[1]
    if name == "BombDefuseState":
        _defuse_state(bomb, value, row, defuses, counts)
    elif name == "CurrentDefuser":
        _defuser(bomb, value, packet, counts)
    elif name == "CurrentDefuseSection":
        bomb["section"] = value
        if attempt is not None:
            attempt["sections_written"].append(value)
            if attempt["outcome"] is not None:  # written after the completion
                attempt["section_at_end"] = value
    elif name == "DefuseProgress":
        if attempt is not None:
            attempt["progress_writes"] += 1
            if attempt["progress_first"] is None:
                attempt["progress_first"] = attempt["progress_max"] = value
            attempt["progress_last"] = value
            attempt["progress_max"] = max(attempt["progress_max"], value)
    elif name == "TimeRemainingToExplode":
        bomb["remaining"] = value
    elif name == "BombHasBeenDefused":
        if attempt is not None:
            attempt["bomb_has_been_defused"] = bool(value)
        else:
            counts["BombHasBeenDefused outside an attempt"] += 1
    else:  # PlantedAtSite
        planted_at_site.setdefault(actor, []).append(value)


def _packet_defuser(bomb, packet):
    """The defuser the bomb named in this very packet, or None."""
    last = bomb["last_defuser"]
    return last[1] if last and last[0] == packet else None


def _defuse_state(bomb, value, row, defuses, counts):
    """Apply one `BombDefuseState` write."""
    time_ms, packet = row["time_ms"], row["packet_id"]
    attempt = bomb["open"]
    bomb["completed"] = None
    if value == 1:
        if attempt is not None:
            counts["defuse starts that superseded an open attempt"] += 1
            _close_defuse(attempt, bomb, time_ms, packet, "superseded")
        bomb["open"] = _new_defuse(time_ms, packet, bomb, _packet_defuser(bomb, packet))
        defuses.append(bomb["open"])
    elif value not in (0, 2):
        counts["defuse states of another value"] += 1
    elif attempt is None:
        counts[f"defuse state {value} without an open attempt"] += 1
        if value == 2:  # a completion with no start keeps its own fields
            orphan = _new_defuse(None, None, bomb, _packet_defuser(bomb, packet))
            _close_defuse(orphan, bomb, time_ms, packet, "completed")
            defuses.append(orphan)
            bomb["completed"] = (packet, orphan)
    else:
        _close_defuse(attempt, bomb, time_ms, packet, "cancelled" if value == 0 else "completed")
        bomb["open"] = None
        if value == 2:
            bomb["completed"] = (packet, attempt)


def _defuser(bomb, value, packet, counts):
    """Apply one `CurrentDefuser` write; 0 names nobody."""
    if not value:
        return
    bomb["last_defuser"] = (packet, value)
    attempt, completed = bomb["open"], bomb["completed"]
    if attempt is None:
        if completed is None or completed[0] != packet:
            return
        attempt = completed[1]
    elif attempt["defuser_net_guid"] is None:
        counts["defusers written after the start"] += 1
    if attempt["defuser_net_guid"] is None:
        attempt["defuser_net_guid"] = value
    elif attempt["defuser_net_guid"] != value:
        counts["defusers that changed within an attempt"] += 1


def _blank_plant():
    return {"start_time_ms": None, "start_packet_id": None, "end_time_ms": None,
            "end_packet_id": None, "duration_ms": None, "outcome": None, "planter_net_guid": None,
            "start_site_param": None, "end_site_param": None, "bomb_planter_net_guid": None,
            "plant_x": None, "plant_y": None, "plant_z": None, "plant_site_param": None,
            "site": None, "site_index": None, "destination_net_guid": None,
            "destination_path": None, "bomb_net_guid": None, "planted_at_site_property": None}


def _close_plant(plant, outcome, call):
    plant.update(end_time_ms=call["time_ms"], end_packet_id=call["packet_id"], outcome=outcome)
    if plant["start_time_ms"] is not None:
        plant["duration_ms"] = call["time_ms"] - plant["start_time_ms"]


def _pair_plants(calls, counts) -> list:
    """Plant attempts from the plant RPC calls, in order."""
    plants, current = [], None
    for call in calls:
        if call["rpc"] not in (PLANT_START, PLANT_CANCEL, PLANTED):
            continue
        params = call["params"]
        if call["rpc"] == PLANT_START:
            if current is not None:
                counts["plant starts superseded by another start"] += 1
                _close_plant(current, "superseded", call)
            current = _blank_plant()
            plants.append(current)
            current.update(start_time_ms=call["time_ms"], start_packet_id=call["packet_id"],
                           planter_net_guid=params.get("Planter"), start_site_param=params.get("PlantSite"))
        elif call["rpc"] == PLANT_CANCEL:
            if current is None:
                counts["plant cancels without an open start"] += 1
                continue
            current["end_site_param"] = params.get("PlantSite")
            _close_plant(current, "cancelled", call)
            current = None
        else:
            if current is None:
                counts["plants without an open start"] += 1
                current = _blank_plant()
                plants.append(current)
            elif (params.get("BombPlanter") and current["planter_net_guid"]
                  and params["BombPlanter"] != current["planter_net_guid"]):
                counts["plants by another player than the open start"] += 1
            location = params.get("PlantLocation") or (None, None, None)
            current.update(bomb_planter_net_guid=params.get("BombPlanter"), plant_x=location[0],
                           plant_y=location[1], plant_z=location[2],
                           plant_site_param=params.get("PlantSite"), end_site_param=params.get("PlantSite"))
            # A bare function-name row is the exporter's fallback for a call it cut short, so
            # a missing PlantSite there, like an unreadable one, is not the omitted default.
            counts["truncated BombPlantedRPC calls"] += "" in params
            if "" in params or ("PlantSite" in params and params["PlantSite"] is None):
                current["site_unreadable"] = True
            _close_plant(current, "planted", call)
            current = None
    if current is not None:
        counts["plant attempts still open at the end"] += 1
        current["outcome"] = "open_at_end"
    return plants


def _site_index(prop_values: list, param, unreadable: bool, counts) -> int | None:
    """The site number from the replicated `PlantedAtSite` writes and the
    `PlantSite` parameter. Neither sent is the omitted default A; a disagreement,
    two property values or a source that was sent but not read (`unreadable`
    parameter, or a property without a value) is None."""
    usable = [v for v in prop_values if v is not None]
    if len(usable) > 1:
        counts["plant site sources disagree"] += 1
    replicated = [v for v in (usable[0] if len(usable) == 1 else None, param) if v is not None]
    if len(set(replicated)) > 1:
        counts["plant site sources disagree"] += 1
        return None
    if len(usable) > 1:
        return None
    if replicated:
        return replicated[0]
    if unreadable or len(usable) != len(prop_values):
        return None
    counts["plant sites from default A"] += 1
    return 0


def _join_sites(plants, effects, sites, spawns, planted_at_site, counts) -> None:
    """Join each planted attempt to its site effect and bomb actor, and name its site."""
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
        unreadable = plant.pop("site_unreadable", False)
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
        prop_values = []
        if len(spawned) == 1:
            prop_values = planted_at_site.get(spawned[0], [])
            usable = [v for v in prop_values if v is not None]
            plant["bomb_net_guid"] = spawned[0]
            plant["planted_at_site_property"] = usable[0] if len(usable) == 1 else None
        else:
            counts["plants without a bomb actor"] += 1
        plant["site_index"] = _site_index(prop_values, plant["plant_site_param"], unreadable, counts)
        plant["site"] = SITE_LETTERS.get(plant["site_index"])
        if letter is not None and plant["site"] is not None and letter != plant["site"]:
            counts["BombDestination name disagrees with plant_site"] += 1
    counts["site effects not matched to a plant"] = sum(id(e) not in used for e in effects)


def _plants(calls, effects, sites, spawns, planted_at_site, counts):
    """Plant attempts from the plant RPC calls, joined to the site effect and bomb
    actor of each plant."""
    plants = _pair_plants(calls, counts)
    _join_sites(plants, effects, sites, spawns, planted_at_site, counts)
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
        if attempt["outcome"] not in ("cancelled", "completed", "bomb_closed"):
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
            "defuses_bomb_closed": outcomes(mine_d, "bomb_closed"),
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
