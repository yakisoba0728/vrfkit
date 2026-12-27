#!/usr/bin/env python3
"""Derive plant and defuse attempts, outcomes and durations from the main stream.

Plant starts, cancels and completions must share a component and round. Keep
unmatched ends and superseded starts. An omitted site retains the legacy A
default separately from the observed index. A destination's name is independent
evidence, never a substitute for a missing or contradictory site.

TimedBomb state writes delimit defuses within each actor lifetime. A wake
continues that lifetime. A completion's final progress and section can follow
its state in the same packet. A cancellation's reset belongs to no attempt.
Ordered stop/start calls can reveal a restart without a state transition.
Durations and progress describe the hold without inferring a player's intent.
--with-beeps adds the observed tick codes and their two neighboring timer
writes. The numeric bands are a diagnostic, never a substitute for a code.

Credit a non-player planter via its preceding actor Instigator. A proxy
defuse also requires a unique matching start RPC and the Wingman class.
"""

from __future__ import annotations

import bisect
import math
from collections import Counter, defaultdict
from itertools import groupby
from operator import itemgetter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import count_lines, non_null_line, load_manifest, run_json_cli
from domain_lifetimes import END_OF_PACKET, actor_boundaries, channel_matches, lifetime_index
from domain_report import closed_counts
from export_scan import SITE_LETTERS, bomb_destinations, plant_site_evidence, read_round_starts
from player_identity import load_player_bodies, pending_bodies
import spike_clock
from spike_calls import (BEGIN as PLANT_START, BOT, CANCEL as PLANT_CANCEL, DEFUSER_KILLED,
                         DONE as DEFUSED, EXPLODE, HALF as DEFUSE_CHECKPOINT, PLANT as PLANTED, PLANTER_KILLED,
                         START as DEFUSE_START, STOP as DEFUSE_STOP, call_key, scoped_call)
from wire_bits import (PROPERTY_COLUMNS as _COLUMNS, InputError, check_typed_column, counted_vector,
                       empty_payload, iter_selected, optional_scalar, require_field_keys, string_codes,
                       text_mask, valid_window)

SCHEMA_VERSION = 1
EVENTS_SUFFIX = "Comp_BombEvents_C_ClassNetCache"
DESTINATION_SUFFIX = "BombDestination_C_ClassNetCache"
TIMED_BOMB_SUFFIX = "TimedBomb.TimedBomb_C"
SITE_EFFECT = "MulticastActivateBombSiteEffects.BombLocation"
UNRESOLVED = "__vrfkit_unresolved"
RPC_PREFIXES = ("BombPlant", "BombDefuse", EXPLODE)
RPC_MEMBERS = {
    PLANT_START: {"Planter": "ref", "PlantSite": "enum"},
    PLANT_CANCEL: {"PlantSite": "enum"},
    PLANTED: {"BombPlanter": "ref", "PlantLocation": "vector", "PlantSite": "enum"},
    DEFUSE_START: {"Defuser": "ref"},
    DEFUSE_STOP: {},
    DEFUSE_CHECKPOINT: {"Defuser": "ref", "CheckpointNumber": "int", "Progress": "float"},
    DEFUSED: {"DefusingCharacter": "ref"},
    PLANTER_KILLED: {"Planter": "ref"},
    DEFUSER_KILLED: {"ShooterCharacter": "ref"},
    EXPLODE: {"PlantSite": "enum"},
}
NOTIFICATIONS = {PLANTER_KILLED: "planter killed notifications", DEFUSER_KILLED: "defuser killed notifications",
                 EXPLODE: "explosion RPC calls"}
RPC_COUNTERS = {fn: "plant RPC calls" if fn.startswith("BombPlant") else "defuse RPC calls" for fn in RPC_MEMBERS}
RPC_COUNTERS.update(NOTIFICATIONS)
BOMB_FIELDS = {"BombDefuseState": "enum", "CurrentDefuser": "ref", "CurrentDefuseSection": "int",
               "DefuseProgress": "float", "TimeRemainingToExplode": "float",
               "BombHasBeenDefused": "bool", "PlantedAtSite": "enum", "BombInitializeComplete": "bool"}
_BOMB_FIELD_SET = frozenset(BOMB_FIELDS)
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
    "TimedBomb rows outside the actor scope", "TimedBomb rows without channel evidence",
    "defuse starts that superseded an open attempt", "defuse restarts recovered from paired RPCs",
    "same-millisecond defuses recovered from paired RPCs",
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
    "plant attempts credited through a proxy Instigator", "defuse attempts credited through a proxy Instigator",
    *NOTIFICATIONS.values(), *spike_clock.COUNTS,
    "Instigator object references read from raw bits", "Instigator rows without a usable value",
    "defuse attempts ended by the bomb actor closing",
)


def _field_code(value):
    if value == "Instigator":
        return 8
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
    instigator = pc.and_(pc.equal(fields, 8), pc.is_null(batch.column("object_net_guid")))
    return pc.or_(bomb, instigator)


def _with_beeps(batch):
    names = text_mask(batch, "field_name", pc.starts_with, spike_clock.BEEP)
    handle = batch.column("handle")
    beep = pc.and_(text_mask(batch, "group_path", pc.equal, spike_clock.CACHE), pc.equal(handle, 1))
    clock = pc.and_(text_mask(batch, "group_path", pc.equal, spike_clock.BOMB), pc.equal(handle, 15))
    return pc.or_kleene(_mask(batch), pc.or_kleene(names, pc.or_kleene(beep, clock)))


def _scalar(row, kind, counts, prefix):
    """The row's value: typed, else read from its raw bits (counted), else None."""
    value, raw = optional_scalar(row, kind, allow_double=True)
    if value is None:
        counts[f"{prefix} rows without a usable value"] += 1
    elif kind == "float" and not math.isfinite(value):
        counts[f"{prefix} rows with a non-finite value"] += 1
        return None
    elif kind == "ref" and raw:
        counts[f"{prefix} object references read from raw bits"] += 1
    elif row["field_name"] in ("PlantedAtSite", "BombPlantedRPC.PlantSite") and value not in SITE_LETTERS:
        raise InputError("unknown replicated plant site")
    return value


def _vector(row, counts):
    check_typed_column(row, "value_str", "invalid spike vector projection")
    return counted_vector(row["value_str"], row["raw_bits"], row["bit_count"], counts,
                          "vector rows with a non-finite value")


def _site_letters(export: Path, counts) -> dict:
    """{destination net GUID: (letter, path)} of every `BombDestination_<letter>` in net_guids."""
    out = bomb_destinations(export, counts, "BombDestination GUIDs named two paths")
    letters = Counter(letter for letter, _ in out.values() if letter)
    counts["site letters named by more than one destination"] = sum(n > 1 for n in letters.values())
    return out


def _new_defuse(time_ms, packet, bomb, defuser, source="state"):
    return {"bomb_net_guid": bomb["guid"], "start_time_ms": time_ms, "start_packet_id": packet,
            "start_source": source if time_ms is not None else None,
            "end_time_ms": None, "end_packet_id": None, "duration_ms": None, "outcome": None,
            "defuser_net_guid": defuser, "section_at_start": bomb["section"], "sections_written": [],
            "section_at_end": None, "checkpoint_numbers": [], "time_remaining_at_start": bomb["remaining"],
            "time_remaining_at_end": None, "progress_writes": 0, "progress_first": None,
            "progress_last": None, "progress_max": None, "bomb_has_been_defused": False}


def _close_defuse(attempt, bomb, time_ms, packet, outcome):
    attempt.update(end_time_ms=time_ms, end_packet_id=packet, outcome=outcome,
                   duration_ms=None if attempt["start_time_ms"] is None else time_ms - attempt["start_time_ms"],
                   section_at_end=bomb["section"], time_remaining_at_end=bomb["remaining"])


def _scan(export: Path, counts: Counter, events, channels, pending=None, beeps=None) -> tuple:
    """`(calls, effects, bombs, defuses, planted_at_site, instigators)` of fields.parquet."""
    calls, open_calls, effects = [], {}, []
    bombs, defuses, planted_at_site = {}, [], {}
    instigators = defaultdict(list)  # actor -> [(position, row)]
    last_packet = -1
    columns = [*_COLUMNS, "channel_index"]
    if beeps:
        columns += ["handle", "compatible_checksum"]
    rows = iter_selected(export / "fields.parquet", columns, _with_beeps if beeps else _mask,
                         require_columns=columns if beeps else _COLUMNS,
                         text_columns=("group_path", "field_name"), collect=(pending,) if pending is not None else ())
    for time_ms, frame in groupby(rows, key=lambda item: item[1]["time_ms"]):
        first_call, writes, scoped = len(calls), [], True
        for ordinal, row in frame:
            require_field_keys(ordinal, row)
            packet, name, group = row["packet_id"], row["field_name"], row["group_path"]
            if packet < last_packet:
                counts["rows out of packet order"] += 1
            last_packet = max(last_packet, packet)
            if beeps and (group == spike_clock.CACHE or (name or "").startswith(spike_clock.BEEP)):
                beeps.observe(ordinal, row)
            elif beeps and group == spike_clock.BOMB and row["handle"] == 15 and name != spike_clock.TIMER:
                raise InputError("incorrect timed bomb clock label")
            elif name == "Instigator":
                instigators[row["actor_net_guid"]].append(((time_ms, packet, ordinal), row))
            elif group.endswith(EVENTS_SUFFIX):
                _rpc_row(row, ordinal, calls, open_calls, counts)
            elif group.endswith(DESTINATION_SUFFIX):
                location = _vector(row, counts)
                effects.append({"time_ms": time_ms, "packet_id": packet,
                                "destination_net_guid": row["actor_net_guid"], "location": location})
            else:
                guid = row["actor_net_guid"]
                position = time_ms, packet, ordinal
                history = events.get(guid, ())
                index = lifetime_index(history, position)
                match = channel_matches(channels.get(guid, ()), position, row.get("channel_index"))
                if (group != spike_clock.BOMB or row["object_net_guid"] is not None or match is False
                        or not guid or guid & 1 or not index or history[index - 1][1:] != ("open", spike_clock.BOMB)):
                    counts["TimedBomb rows outside the actor scope"] += 1
                    scoped = False
                    if beeps and name == spike_clock.TIMER:
                        raise InputError("incorrect timed bomb clock owner")
                    continue
                counts["TimedBomb rows without channel evidence"] += match is None
                row["lifetime"] = guid, index
                row["value"] = _scalar(row, BOMB_FIELDS[name], counts, "TimedBomb")
                if beeps and name == spike_clock.TIMER:
                    beeps.clock(ordinal, row)
                writes.append((ordinal, row))
        if scoped and first_call < len(calls):
            _restart(calls[first_call:], writes, events, bombs, defuses, counts)
        for _, row in writes:
            _bomb_row(row, bombs, defuses, planted_at_site, counts)
    return calls, effects, bombs, defuses, planted_at_site, instigators


def recovered_starts(export, available):
    """Corroborate same-frame pairs for rounds only when the state projection is present."""
    if not available.issuperset(_COLUMNS) or not (export / "actors.parquet").is_file():
        return {}
    channels = defaultdict(list)
    events = actor_boundaries(export / "actors.parquet", channels=channels)
    attempts = _scan(export, Counter(), events, channels)[3]
    return {a["start_time_ms"]: a["start_source"] for a in attempts if a["start_source"] in ("instant", "restart")}


def _proxy_body(at, writes, events, bodies, counts, *, require_bot):
    """Resolve the latest strictly earlier actor-level Instigator in this lifetime."""
    write = max((item for item in writes if item[0] < at), key=itemgetter(0), default=None)
    if write is None:
        return None
    # Actor opens precede their packet's fields. Closes follow all of them.
    path = None
    for position, event, name in reversed(events):
        if position <= at:
            if event == "close" or position > write[0]:
                return None
            path = name
            break
    if require_bot and (path != BOT or write[1]["group_path"] != BOT):
        return None
    source = _scalar(write[1], "ref", counts, "Instigator")
    if source in bodies:
        return source, path.rsplit("/", 1)[-1] if path else None
    return None


def _close_open_defuses(bombs: dict, events: dict, counts: Counter) -> None:
    """End each attempt no state write closed: at its bomb actor's close, else open."""
    for (guid, index), bomb in bombs.items():
        attempt = bomb["open"]
        if attempt is None:
            continue
        history = events.get(guid, ())
        if index < len(history) and history[index][1] == "close":
            time_ms, packet, _ = history[index][0]
            counts["defuse attempts ended by the bomb actor closing"] += 1
            _close_defuse(attempt, bomb, time_ms, None if packet == END_OF_PACKET else packet,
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


def _attribute(attempts, events, instigators, bodies, counts, action):
    for record in attempts:
        guid = _planter(record) if action == "plant" else record["defuser_net_guid"]
        via = None
        at = record.pop("_credit_at", None)
        if at and guid and guid not in bodies and guid in instigators:
            found = _proxy_body(at, instigators[guid], events.get(guid, ()), bodies, counts,
                                require_bot=action == "defuse")
            if found:
                guid, via = found
                counts[f"{action} attempts credited through a proxy Instigator"] += 1
        record["subject"] = bodies.get(guid) if guid else None
        record["via_proxy_class"] = via
        record["credited_body_net_guid"] = guid if record["subject"] is not None else None
        counts[f"{action} attempts without a player body"] += record["subject"] is None


def _place(record: dict, starts: list, round_numbers: list, counts: Counter) -> None:
    anchor = _anchor(record, "time_ms")
    index = bisect.bisect_right(starts, anchor) - 1 if anchor is not None else -1
    counts["attempts before the first round"] += index < 0
    record["round_number"] = round_numbers[index] if index >= 0 else None


def build(export: Path, *, with_beeps=False) -> dict:
    manifest = load_manifest(export)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    pending = pending_bodies()
    starts, round_numbers = read_round_starts(export)

    channels = defaultdict(list)
    events = actor_boundaries(export / "actors.parquet", channels=channels)
    spawns = {(guid, index): position[0] for guid, history in events.items()
              for index, (position, event, path) in enumerate(history, 1)
              if guid and not guid & 1 and event == "open" and path == spike_clock.BOMB}
    beeps = spike_clock.Beeps.read(export, manifest) if with_beeps else None
    calls, effects, bombs, defuses, planted_at_site, instigators = _scan(export, counts, events, channels, pending, beeps)
    bodies = load_player_bodies(export, manifest, pending=pending).subjects
    subjects = sorted({p["subject"] for p in manifest.get("players", ()) if p.get("subject")})
    _close_open_defuses(bombs, events, counts)
    sites = _site_letters(export, counts)
    streams = defaultdict(list)
    for call in calls:
        if call["rpc"] in (PLANT_START, PLANT_CANCEL, PLANTED):
            streams[bisect.bisect_right(starts, call["time_ms"]), *call["key"][:2]].append(call)
    plants = [plant for stream in streams.values() for plant in _pair_plants(stream, counts)]
    _join_sites(plants, effects, sites, spawns, planted_at_site, counts)
    spike_clock.attach(plants, calls, bombs, events, counts)
    _match_defuse_rpcs(calls, defuses, counts)

    _attribute(plants, events, instigators, bodies, counts, "plant")
    _attribute(defuses, events, instigators, bodies, counts, "defuse")
    counts["defuse attempts without a defuser"] = sum(r["defuser_net_guid"] is None for r in defuses)
    for record in (*plants, *defuses):
        if record["duration_ms"] is not None and record["duration_ms"] < 0:
            raise InputError("attempt end precedes its start")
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
            "counts": closed_counts(counts, COUNT_KEYS), **(beeps.finish() if beeps else {})}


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
    key = call_key(row)
    current = open_calls.get(base)
    if member and member not in RPC_MEMBERS[base]:
        counts["bomb RPC unrecognised members"] += 1
        return
    if (current is not None and current["key"] == key and current["last_order"] + 1 == ordinal
            and member not in current["params"]):
        call = current
    else:
        if member and current is not None and current["key"] == key:
            counts["bomb RPC calls sharing a packet"] += 1
        call = {"rpc": base, "order": ordinal, "time_ms": row["time_ms"], "packet_id": row["packet_id"],
                "params": {}, "key": key}
        open_calls[base] = call
        calls.append(call)
        counts[RPC_COUNTERS[base]] += 1
    call["last_order"] = ordinal
    if not member:  # truncated fallback after parameter rows, or zero-parameter RPC
        call["params"][""] = row
        return
    kind = RPC_MEMBERS[base][member]
    call["params"][member] = (_vector(row, counts) if kind == "vector"
                              else _scalar(row, kind, counts, "bomb RPC"))


def _valid_stop(call):
    row = call["params"][""]
    return empty_payload(row) and all(row[k] is None for k in ("value_bool", "value_i64", "value_f64", "value_str"))


def _active_bomb(history, index, first):
    at = first["time_ms"], first["packet_id"], first["order"]
    if not index or lifetime_index(history, at) != index:
        return False
    _, event, path = history[index - 1]
    return event == "open" and path == spike_clock.BOMB


def _instant_reset(calls, fields, history, index):
    """A second stop needs an active actor and a complete cancellation reset."""
    stop, start, final = calls
    if not _active_bomb(history, index, stop):
        return False
    return (final["key"][:2] == start["key"][:2] and final["packet_id"] >= start["packet_id"]
            and _valid_stop(final)
            and set(fields) == {"TimeRemainingToExplode", "BombDefuseState", "CurrentDefuser", "DefuseProgress"}
            and fields["BombDefuseState"] == fields["CurrentDefuser"] == 0
            and fields["DefuseProgress"] in (0, 3.5) and (fields["TimeRemainingToExplode"] or 0) > 0)


def _tap(start, stop, writes, events, bombs, defuses, counts):
    """A hold can start and stop between two successive clock writes."""
    who = start["params"].get("Defuser")
    if len(writes) != 1 or not who or set(start["params"]) != {"Defuser"} or not _valid_stop(stop):
        return
    i, row = writes[0]
    key = row["lifetime"]
    bomb = bombs.get(key)
    if (not bomb or bomb["open"] or bomb["completed"] or row["field_name"] != "TimeRemainingToExplode"
            or not valid_window(row["raw_bits"], row["bit_count"], 64)
            or not start["last_order"] < stop["order"] <= stop["last_order"] < i
            or not start["packet_id"] < stop["packet_id"] < row["packet_id"]
            or not _active_bomb(events.get(key[0], ()), key[1], start)):
        return
    t, clock = start["time_ms"], bomb["clock"]
    if (not clock.initialized or clock.last_ms is None or clock.last_ms >= t
            or row["value"] is None or not 0 < row["value"] < clock.last_s):
        return
    actor = events.get(who, ())
    at = lifetime_index(actor, (t, start["packet_id"], start["order"]))
    if not at or actor[at-1][1] != "open" or not (actor[at-1][2] or "").endswith("_PC_C"):
        return
    attempt = _new_defuse(t, start["packet_id"], bomb, who, "instant")
    _close_defuse(attempt, bomb, t, stop["packet_id"], "cancelled")
    defuses.append(attempt)
    counts["same-millisecond defuses recovered from paired RPCs"] += 1


def _restart(calls, writes, events, bombs, defuses, counts):
    """Handle a restart hidden between replicated bomb states."""
    calls = [c for c in calls if c["rpc"] not in NOTIFICATIONS]
    names = [c["rpc"] for c in calls]
    if not writes or len(calls) not in (2, 3):
        return
    source = calls[0]["key"]
    if (not scoped_call(source) or any(c["key"][:2] != source[:2] or c["key"][4:] != source[4:]
                                       for c in calls[1:])):
        return
    if names == [DEFUSE_START, DEFUSE_STOP]:
        _tap(*calls, writes, events, bombs, defuses, counts)
        return
    if names not in ([DEFUSE_STOP, DEFUSE_START], [DEFUSE_STOP, DEFUSE_START, DEFUSE_STOP]):
        return
    stop, start = calls[:2]
    who = start["params"].get("Defuser")
    if (not who or stop["packet_id"] > start["packet_id"] or calls[-1]["last_order"] >= writes[0][0]
            or calls[-1]["packet_id"] > writes[0][1]["packet_id"]
            or set(start["params"]) != {"Defuser"} or not _valid_stop(stop)):
        return
    # Actor closes are joined after this scan. An earlier bomb may still
    # have a pending attempt, so require a unique bomb in this frame.
    key = writes[0][1]["lifetime"]
    bomb = bombs.get(key)
    if not bomb or not bomb["open"] or bomb["open"]["defuser_net_guid"] != who:
        return
    time = start["time_ms"]
    if bomb["open"]["start_time_ms"] >= time or any(row["lifetime"] != key for _, row in writes):
        return
    fields = {row["field_name"]: row["value"] for _, row in writes}
    if fields.get("DefuseProgress") is None or len(fields) != len(writes):
        return
    source = "restart"
    if len(calls) == 3:
        # Only the final reset is replicated. It ends the second hold.
        if not _instant_reset(calls, fields, events.get(key[0], ()), key[1]):
            return
        source = "instant"
        counts["same-millisecond defuses recovered from paired RPCs"] += 1
    elif set(fields) - {"TimeRemainingToExplode", "DefuseProgress"}:
        return
    else:
        counts["defuse restarts recovered from paired RPCs"] += 1
    _close_defuse(bomb["open"], bomb, time, stop["packet_id"], "cancelled")
    bomb["open"] = _new_defuse(time, start["packet_id"], bomb, who, source)
    defuses.append(bomb["open"])


def _in_packet(observation, packet):
    """Use the adjacent defuser or completion only in its own packet."""
    return observation[1] if observation and observation[0] == packet else None


def _bomb_row(row, bombs, defuses, planted_at_site, counts):
    actor, name, packet = row["lifetime"], row["field_name"], row["packet_id"]
    bomb = bombs.get(actor)
    if bomb is None:
        bomb = {"guid": actor[0], "open": None, "section": None, "remaining": None, "clock": spike_clock.Clock(),
                "last_defuser": None, "completed": None}
        bombs[actor] = bomb
    value = row["value"]
    attempt = bomb["open"] or _in_packet(bomb["completed"], packet)
    if name == "PlantedAtSite":
        planted_at_site.setdefault(actor, []).append(value)
    elif name in ("TimeRemainingToExplode", "BombInitializeComplete"):
        bomb["clock"].observe(row)
        if name == "TimeRemainingToExplode":
            bomb["remaining"] = value
    elif name == "CurrentDefuser":
        _defuser(bomb, attempt, value, packet, counts)
    elif name == "BombDefuseState":
        if value is not None:
            _defuse_state(bomb, value, row, defuses, counts)
        bomb["last_defuser"] = None
    elif name == "CurrentDefuseSection":
        bomb["section"] = value  # An unreadable write also supersedes the previous snapshot.
        if attempt is not None:
            if value is not None:
                attempt["sections_written"].append(value)
            if attempt["outcome"] is not None:
                attempt["section_at_end"] = value
    elif value is None:
        return
    elif name == "DefuseProgress":
        if attempt is not None:
            attempt["progress_writes"] += 1
            if attempt["progress_first"] is None:
                attempt["progress_first"] = attempt["progress_max"] = value
            attempt["progress_last"] = value
            attempt["progress_max"] = max(attempt["progress_max"], value)
    elif name == "BombHasBeenDefused":
        if attempt is not None:
            attempt["bomb_has_been_defused"] = bool(value)
        else:
            counts["BombHasBeenDefused outside an attempt"] += 1


def _defuse_state(bomb, value, row, defuses, counts):
    """Apply one `BombDefuseState` write."""
    time_ms, packet = row["time_ms"], row["packet_id"]
    attempt = bomb["open"]
    bomb["completed"] = None
    if value == 1:
        if attempt is not None:
            counts["defuse starts that superseded an open attempt"] += 1
            _close_defuse(attempt, bomb, time_ms, packet, "superseded")
        bomb["open"] = _new_defuse(time_ms, packet, bomb, _in_packet(bomb["last_defuser"], packet))
        defuses.append(bomb["open"])
    elif value not in (0, 2):
        counts["defuse states of another value"] += 1
    elif attempt is None:
        counts[f"defuse state {value} without an open attempt"] += 1
        if value == 2:  # a completion with no start keeps its own fields
            orphan = _new_defuse(None, None, bomb, _in_packet(bomb["last_defuser"], packet))
            _close_defuse(orphan, bomb, time_ms, packet, "completed")
            defuses.append(orphan)
            bomb["completed"] = (packet, orphan)
    else:
        _close_defuse(attempt, bomb, time_ms, packet, "cancelled" if value == 0 else "completed")
        bomb["open"] = None
        if value == 2:
            bomb["completed"] = (packet, attempt)


def _defuser(bomb, attempt, value, packet, counts):
    """Apply one `CurrentDefuser` write; 0 names nobody."""
    bomb["last_defuser"] = (packet, value) if value else None
    if not value or attempt is None:
        return
    if attempt["defuser_net_guid"] is None:
        counts["defusers written after the start"] += attempt is bomb["open"]
        attempt["defuser_net_guid"] = value
        bomb["last_defuser"] = None  # Already consumed, including by a same-packet completion.
    elif attempt["defuser_net_guid"] != value:
        counts["defusers that changed within an attempt"] += 1


def _blank_plant():
    return dict.fromkeys((
        "start_time_ms", "start_packet_id", "end_time_ms", "end_packet_id", "duration_ms", "outcome",
        "planter_net_guid", "start_site_param", "end_site_param", "bomb_planter_net_guid", "plant_x",
        "plant_y", "plant_z", "plant_site_param", "site", "site_index", "destination_net_guid",
        "destination_path", "bomb_net_guid", "planted_at_site_property", "observed_site_index",
        "destination_site", "site_source", "site_agrees_with_destination"))


def _close_plant(plant, outcome, call):
    plant.update(end_time_ms=call["time_ms"], end_packet_id=call["packet_id"], outcome=outcome)
    if plant["start_time_ms"] is not None:
        plant["duration_ms"] = call["time_ms"] - plant["start_time_ms"]


def _pair_plants(calls, counts) -> list:
    """Plant attempts from the plant RPC calls, in order."""
    plants, current = [], None
    for call in calls:
        params = call["params"]
        at = call["time_ms"], call["packet_id"], call["order"]
        if call["rpc"] == PLANT_START:
            if current is not None:
                counts["plant starts superseded by another start"] += 1
                _close_plant(current, "superseded", call)
            current = _blank_plant()
            plants.append(current)
            current.update(start_time_ms=call["time_ms"], start_packet_id=call["packet_id"], _credit_at=at,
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
            if params.get("BombPlanter"):
                current["_credit_at"] = at
            location = params.get("PlantLocation") or (None, None, None)
            current.update(bomb_planter_net_guid=params.get("BombPlanter"), plant_x=location[0],
                           plant_y=location[1], plant_z=location[2],
                           plant_site_param=params.get("PlantSite"), end_site_param=params.get("PlantSite"))
            current["_complete"] = (scoped_call(call["key"]) and list(params) == ["PlantLocation", "BombPlanter"]
                                    and params["PlantLocation"] is not None and bool(params["BombPlanter"]))
            counts["truncated BombPlantedRPC calls"] += "" in params
            if "" in params or ("PlantSite" in params and params["PlantSite"] is None):
                current["site_unreadable"] = True
            _close_plant(current, "planted", call)
            current = None
    if current is not None:
        counts["plant attempts still open at the end"] += 1
        current["outcome"] = "open_at_end"
    return plants


def _site_index(plant, prop_values, unreadable, letter, counts):
    usable = [value for value in prop_values if value is not None]
    if len(usable) == 1:
        plant["planted_at_site_property"] = usable[0]
    index, evidence = plant_site_evidence(
        plant["planted_at_site_property"], plant["plant_site_param"], letter, planted=True,
        complete=plant.pop("_complete"),
        unreadable=unreadable or None in prop_values, ambiguous=len(usable) > 1)
    plant.update(evidence)
    counts["plant site sources disagree"] += evidence["site_source"] in ("ambiguous", "conflict")
    counts["plant sites from default A"] += evidence["site_source"] == "omitted"
    counts["BombDestination name disagrees with plant_site"] += evidence["site_agrees_with_destination"] is False
    return index


def _join_sites(plants, effects, sites, spawns, planted_at_site, counts) -> None:
    """Join each planted attempt to its site effect and bomb actor, and name its site."""
    def key(plant):
        return plant["end_time_ms"], (plant["plant_x"], plant["plant_y"], plant["plant_z"])

    finished = [p for p in plants if p["outcome"] == "planted"]
    locations = Counter(map(key, finished))
    times = Counter(p["end_time_ms"] for p in finished)
    by_location = defaultdict(list)
    for effect in effects:
        by_location[effect["time_ms"], effect["location"]].append(effect)
    used = set()
    bomb_by_time = defaultdict(list)
    for guid, time_ms in spawns.items():
        bomb_by_time[time_ms].append(guid)
    for plant in finished:
        unreadable = plant.pop("site_unreadable", False)
        location = key(plant)
        match = by_location.get(location, ()) if locations[location] == 1 else ()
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
        if len(spawned) == 1 and times[plant["end_time_ms"]] == 1:
            prop_values = planted_at_site.get(spawned[0], [])
            plant["bomb_net_guid"] = spawned[0][0]
            plant["_lifetime"] = spawned[0]
        else:
            counts["plants without a bomb actor"] += 1
            plant["_complete"] &= times[plant["end_time_ms"]] == 1
            # An explicit write on an unassignable candidate is not an omitted enum.
            unreadable |= any(actor in planted_at_site for actor in spawned)
        plant["site_index"] = _site_index(plant, prop_values, unreadable, letter, counts)
        plant["site"] = SITE_LETTERS.get(plant["site_index"])
    counts["site effects not matched to a plant"] = sum(id(e) not in used for e in effects)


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
    anchors = {(c["time_ms"], c["params"].get("Defuser")): c for c in rpc[DEFUSE_START]}
    unique = {key for key, n in starts.items() if n == 1}
    attempts = Counter((a["start_time_ms"], a["defuser_net_guid"]) for a in defuses)
    for attempt in defuses:
        if attempt["start_time_ms"] is None:
            continue
        key = (attempt["start_time_ms"], attempt["defuser_net_guid"])
        if attempt["defuser_net_guid"] and starts[key] > 0:
            if key in unique and attempts[key] == 1:
                call = anchors[key]
                if call["packet_id"] <= attempt["start_packet_id"]:
                    attempt["_credit_at"] = call["time_ms"], call["packet_id"], call["order"]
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
                and defuser and a["defuser_net_guid"] == defuser]
        number = call["params"].get("CheckpointNumber")
        if len(held) == 1 and number is not None:
            held[0]["checkpoint_numbers"].append(number)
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
    yield from count_lines(document["counts"])
    if "beep_counts" in document:
        yield f"  bomb beeps: {document['beep_counts']}"
    yield f"  plant outcomes: {s['plant_outcomes']}"
    yield f"  defuse outcomes: {s['defuse_outcomes']}"
    yield f"  plants by site: {s['plants_by_site']}"
    common = ("subject", "round_number", "duration_ms")
    yield non_null_line(document["plant_attempts"], (*common, "plant_x", "site", "bomb_net_guid"), "plants")
    yield non_null_line(document["defuse_attempts"], (*common, "defuser_net_guid", "progress_last"), "defuses")
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)],
                        switches={"with_beeps": "add transmitted tick states and clock evidence"})


if __name__ == "__main__":
    raise SystemExit(main())
