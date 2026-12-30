"""Validate effect endpoints without using movement-clock proximity as a tie breaker."""
from __future__ import annotations

import math
import struct
from collections import defaultdict

from ..wire import COORDINATE_COLUMNS, WireError, packed_guid
from . import continuous_effects as fx
from .blind_assets import EFFECTS, GUIDE
from .blind_manager import window
from .export_scan import SAMPLED_12_10_TO_13_00
from .parameters import call_streams, marked_calls, markers, value_probe
from .reader import union
from .respawns import typed

LOCATION = "FXC.FinalLocation"
PLAY_HEAD = fx.PLAY + ".EffectContainer"
ENDPOINTS = (fx.PLAY, fx.STOP)
IDENTITIES = tuple(name + ".EffectID" for name in ENDPOINTS)
COLUMNS = {k: fx.PROJECTIONS[k] for k in (
    *fx.VECTOR, "VectorValues", "EffectContainer", "WaitOnReplicationActor", "ClientControllerThatTriggered",
    "AllianceFilter", "EffectID", "SourceID", "bLocalEffect", "bTransient", "StartMovementTime", "StopMovementTime")}


def select(scan):
    return markers(scan, (PLAY_HEAD, *IDENTITIES), [fx.ARGS[0][1], fx.ID[0][1]])


def prepare(source, roster, entries, selected=None):
    index = defaultdict(list)
    for entry in entries:
        if entry["checkpoint_index"] is None:
            index[entry["values"]["EffectID"]].append(entry["entry_index"])
    assets = {n for n, (path, _) in roster.registry.items() if path in EFFECTS}
    plan = None
    if assets or index:
        probe = union(value_probe((PLAY_HEAD,), fx.ARGS[0][1], assets, packed_guid),
                      value_probe(IDENTITIES, fx.ID[0][1], index, lambda n: struct.pack("<q", n)))
        heads = {PLAY_HEAD, fx.CLIENT + ".EffectManagerComponent",
                 fx.STOP + (".SourceID" if roster.build in fx.SOURCE_FIRST else ".EffectID")}
        plan = marked_calls(source, probe, heads, reason="blind_effect_boundary", selected=selected)
    return index, plan


def _ids(run):
    keys = set()
    for _, row in run:
        if row["field_name"] in IDENTITIES or row["compatible_checksum"] == fx.ID[0][1]:
            keys.add(row["value_i64"])
            raw = row["raw_bits"]
            if isinstance(raw, bytes) and len(raw) == 8:
                keys.add(int.from_bytes(raw, "little", signed=True))
    return keys


def _decode(decoder, run):
    if decoder.build in SAMPLED_12_10_TO_13_00:
        raise WireError("blind_effect_build")
    for _, row in run:
        name = (row["field_name"] or "").partition(".")[2]
        if name not in COLUMNS:
            raise WireError("blind_effect_parameter")
        typed(row, COLUMNS[name])
    data = decoder.command(run)
    stop = data["function"] == fx.STOP
    time = data["movement_time"]
    if stop and time is None or time is not None and not (stop and time == -1):
        if time is None or time * 128 % 1 or not 0 <= time * 128 < 2**32:
            raise WireError("blind_effect_clock")
    if data["transient"] or data["local"]:
        raise WireError("blind_effect_flags")
    if not stop:
        rule = EFFECTS.get(data["container_path"])
        if not rule or rule.effect[1] != data["container_package"]:
            raise WireError("blind_effect_asset")
        controller = data["controller_net_guid"]
        xform = dict(zip(fx.VECTOR, ((0.,) * 3, (0.,) * 3, (1.,) * 3), strict=True))
        if (data["wait_on_actor_net_guid"] != 0 or data["alliance_filter"] != 3
                or controller is not None and (not controller or controller & 1)
                or data["transform"] != xform or data["vectors"].keys() != {LOCATION}):
            raise WireError("blind_effect_values")
    return data


def command(run, decode):
    record = dict(first_row_ordinal=run[0][0], last_row_ordinal=run[-1][0],
                  **{key: run[0][1][key] for key in COORDINATE_COLUMNS},
                  windows=[window(i, row) for i, row in run], event=None)
    try:
        event = decode(run)
        record.update(status="decoded", event=event)
        for cell, (_, row) in zip(record["windows"], run, strict=True):
            cell["raw_bits_hex"] = row["raw_bits"].hex()
    except WireError as exc:
        record["status"] = str(exc)
    return record


def _proof(calls, entry, point, index):
    if len(calls) != 1 or not point:
        return None
    call, = calls
    event = call["event"]
    if (not event or call["entry_candidates"] != [entry["entry_index"]] or call["time_ms"] != point["time_ms"]
            or call["packet_id"] >= point["packet_id"] or call["channel_index"] != entry["channel_index"]
            or call["last_row_ordinal"] >= index or event["target_net_guid"] != entry["actor_net_guid"]):
        return None
    identity = ("effect_id", "source_id", "local", "transient")
    if all(event[k] == entry["values"][member] for k, (member, _) in zip(identity, fx.ID, strict=True)):
        return call
    return None


class Effects:
    @classmethod
    def read(cls, source, roster, entries, *, selected=None):
        index, plan = prepare(source, roster, entries, selected)
        runs, = call_streams(source, plan)
        return cls(roster, index, runs)

    def __init__(self, roster, index, runs):
        self.by_entry = defaultdict(list)
        self.calls = []
        decoder = fx.Decoder(roster)
        for run in runs:
            result = command(run, lambda group: _decode(decoder, group))
            self.calls.append(result)
            keys = sorted(i for key in _ids(run) for i in index.get(key, ()))
            result["entry_candidates"] = keys
            functions = {(run[0][1]["field_name"] or "").partition(".")[0]}
            if result["group_path"] == fx.CNC:
                functions.update(name for name in ENDPOINTS if result["handle"] in fx.ROUTES[name][0])
            for key in keys:
                for fn in functions:
                    self.by_entry[key, fn].append(result)

    def connect(self, entry, rule):
        v = entry["values"]
        plays, stops = (self.by_entry[entry["entry_index"], name] for name in ENDPOINTS)
        nominal = math.ceil(v["InitialDuration"] * 128)
        link = dict(play_candidates=[row["first_row_ordinal"] for row in plays],
                    stop_candidates=[row["first_row_ordinal"] for row in stops], nominal_ticks=nominal,
                    play_row=None, location=None, start_tick=None, start_difference=None,
                    stop_row=None, stop_time=None, stop_tick=None, stop_difference=None)
        if not rule or entry["checkpoint_index"] is not None or entry["invalidated_at"] is not None:
            return link
        first = entry["first_parent_ordinal"]
        head = _proof(plays, entry, entry, first)
        if not head or head["event"]["container_path"] != rule.effect[0]:
            return link
        start = int(v["StartNetMovementTime"] * 128)
        event = head["event"]
        link.update(play_row=head["first_row_ordinal"], location=event["vectors"][LOCATION])
        if event["movement_time"] is not None:
            tick = int(event["movement_time"] * 128)
            link.update(start_tick=tick, start_difference=tick - start)
        end = entry["end"]
        tail = _proof(stops, entry, end, end and end["parent_row_ordinal"])
        if (tail and tail["first_row_ordinal"] > first and tail["packet_id"] > entry["packet_id"]
                and tail["time_ms"] > entry["time_ms"] and tail["event"]["manager_net_guid"] == event["manager_net_guid"]):
            stamp = tail["event"]["movement_time"]
            link.update(stop_time=stamp, stop_row=tail["first_row_ordinal"])
            if stamp != -1:
                tick = int(stamp * 128)
                link.update(stop_tick=tick, stop_difference=tick - start - nominal)
        return link


def confirmed_refreshes(source, roster, population):
    """Gate inherited causers on two closed effects and three independent duration writes."""
    out = set()
    candidates = [row for row in population.entries if "CausingActor" in row["inherited"]]
    if not candidates:
        return out
    arrays = {row["last_row_ordinal"]: row for row in population.writes if row["kind"] == "array"}
    effects = Effects.read(source, roster, population.entries)
    for fresh in candidates:
        i = fresh["first_parent_ordinal"]
        gone = arrays[i]["state"]["departures"]
        if len(gone) != 1 or not fresh["end"]:
            continue
        old = population.entries[gone[0]]
        pair = (old, fresh)
        actor = fresh["values"]["CausingActor"]
        if old["inherited"] or any(row["moves"] or row["causer_clear"] or row["config_path"] != GUIDE.config[0]
                                   or (roster.actors.at(actor, row) or {}).get("class_path") not in GUIDE.causers for row in pair):
            continue
        start, end = arrays[old["first_parent_ordinal"]], arrays[fresh["end"]["parent_row_ordinal"]]
        if (start["delta"]["size"] != 1 or end["delta"]["size"] != 0
                or any(not row["duration"]["adjacent"] or not row["duration"]["max_equal"] for row in (start, arrays[i], end))):
            continue
        a, b = (effects.connect(row, GUIDE) for row in pair)
        if (a["start_difference"] == a["stop_difference"] == b["stop_difference"] == 0
                and a["start_tick"] == b["start_tick"] and b["play_row"] < a["stop_row"]):
            before, play = (effects.by_entry[row["entry_index"], fx.PLAY][0] for row in pair)
            stop, = effects.by_entry[old["entry_index"], fx.STOP]
            if (old["packet_id"] < play["packet_id"] < stop["packet_id"]
                    and before["event"]["manager_net_guid"] == play["event"]["manager_net_guid"]):
                out.add(i)
    return out
