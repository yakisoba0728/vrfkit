"""Corroborate blind entries with independent continuous effect commands.

Managers have different NetGUIDs. Match their common actor, the complete
effect ID, the exact asset and packet order. Clock differences, including
an omitted play clock, are observations and never decide a tie.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing
import math
import struct

import pyarrow as pa
import pyarrow.compute as pc

from blind_assets import EFFECTS, GUIDE
from blind_manager import COLUMNS, UNOBSERVED, window
from combat_reports import _typed
import continuous_effects as fx
from wire_bits import WireError, iter_selected, packed_guid, sorted_u32, text_mask

LOCATION = "FXC.FinalLocation"
CONTAINER = fx.PLAY + ".EffectContainer"
IDS = (fx.PLAY + ".EffectID", fx.STOP + ".EffectID")
MARKER_COLUMNS = ["field_name", "compatible_checksum", "value_i64", "raw_bits", "packet_id"]
TYPES = {
    "EffectContainer": "value_i64", "WaitOnReplicationActor": "value_i64", "VectorValues": "value_str",
    "249": "value_str", "Translation": "value_str", "Scale3D": "value_str", "EffectID": "value_i64",
    "SourceID": "value_str", "bLocalEffect": "value_bool", "bTransient": "value_bool",
    "ClientControllerThatTriggered": "value_i64", "StartMovementTime": "value_f64",
    "AllianceFilter": "value_i64", "StopMovementTime": "value_f64",
}


def _selector(names, checksum, numbers, encode):
    labels = pa.array(names)
    typed = pa.array(sorted(numbers), pa.int64())
    raw = pa.array([encode(n) for n in numbers], pa.binary())

    def matches(batch):
        field = pc.or_kleene(text_mask(batch, "field_name", pc.is_in, labels),
                             pc.equal(batch.column("compatible_checksum"), checksum))
        value = pc.or_kleene(pc.is_in(batch.column("value_i64"), typed), pc.is_in(batch.column("raw_bits"), raw))
        return pc.and_kleene(field, value)

    return matches


def selected(export, roster, entries, *, collect=()):
    """Seek by either representation, then recover the complete contiguous calls."""
    ids = {e["values"]["EffectID"] for e in entries if e["checkpoint_index"] is None}
    assets = {n for n, (name, _) in roster.registry.items() if name in EFFECTS}
    if not ids and not assets and not collect:
        return
    asset = _selector([CONTAINER], fx.BEFORE[0][1], assets, packed_guid)
    effect = _selector(IDS, fx.ID[0][1], ids, lambda n: struct.pack("<q", n))

    def mask(batch):
        return pc.or_kleene(asset(batch), effect(batch))

    yield from _packets(export, mask, lambda rows: fx.grouped(rows, roster.build), collect=collect)


def packet_mask(markers):
    packets = sorted_u32(set(markers.values()))
    return lambda batch: pc.is_in(batch.column("packet_id"), packets)


def marked_groups(rows, markers, split):
    """Packet selection is broad. Keep only calls containing actual markers."""
    for group in split(rows):
        found = [i for i, _ in group if i in markers]
        if found:
            for i in found:
                del markers[i]
            yield group
    if markers:
        raise WireError("blind_effect_boundary")


def _packets(export, mask, split, *, collect=()):
    """Resolve selector hits to whole RPC windows without reading unrelated packets."""
    path = export / "fields.parquet"
    with closing(iter_selected(path, MARKER_COLUMNS, mask, collect=collect)) as hits:
        markers = {i: row["packet_id"] for i, row in hits}
    if markers:
        with closing(iter_selected(path, COLUMNS, packet_mask(markers), probe_columns=["packet_id"])) as rows:
            yield from marked_groups(rows, markers, split)


def _decode(decoder, rows):
    if decoder.build in UNOBSERVED:
        raise WireError("blind_effect_build")
    for _, row in rows:
        key = (row["field_name"] or "").partition(".")[2]
        if key not in TYPES:
            raise WireError("blind_effect_parameter")
        _typed(row, TYPES[key])
    event = decoder.decode(rows)
    clock = event["movement_time"]
    if clock is None:
        if event["function"] == fx.STOP:
            raise WireError("blind_effect_clock")
    elif not (event["function"] == fx.STOP and clock == -1.):
        if (clock*128) % 1 or not 0 <= clock*128 <= 0xFFFFFFFF:
            raise WireError("blind_effect_clock")
    if event["local"] or event["transient"]:
        raise WireError("blind_effect_flags")
    if event["function"] == fx.PLAY:
        rule = EFFECTS.get(event["container_path"])
        if not rule or event["container_package"] != rule.effect[1]:
            raise WireError("blind_effect_asset")
        controller = event["controller_net_guid"]
        transform = event["transform"]
        if (event["wait_on_actor_net_guid"] != 0 or event["alliance_filter"] != 3
                or controller is not None and (not controller or controller & 1)
                or transform["249"] != (0., 0., 0.) or transform["Translation"] != (0., 0., 0.)
                or transform["Scale3D"] != (1., 1., 1.) or event["vectors"].keys() != {LOCATION}):
            raise WireError("blind_effect_values")
    return event


def _numbers(rows):
    # A broken duplicate must still participate in ambiguity checks, even
    # when its raw and typed columns point at two different entries.
    numbers = set()
    for _, row in rows:
        if row["field_name"] in IDS or row["compatible_checksum"] == fx.ID[0][1]:
            numbers.add(row["value_i64"])
            raw = row["raw_bits"]
            if isinstance(raw, (bytes, bytearray, memoryview)) and len(raw) == 8:
                numbers.add(int.from_bytes(raw, "little", signed=True))
    return numbers


def _match(commands, entry, when, ordinal):
    if not when or len(commands) != 1:
        return None
    record, = commands
    event = record["event"]
    if (not event or record["entry_candidates"] != [entry["entry_index"]]
            or record["time_ms"] != when["time_ms"] or record["packet_id"] >= when["packet_id"]
            or record["last_row_ordinal"] >= ordinal or record["channel_index"] != entry["channel_index"]
            or event["target_net_guid"] != entry["actor_net_guid"]):
        return None
    values = entry["values"]
    for param, (key, _) in zip(("effect_id", "source_id", "local", "transient"), fx.ID, strict=True):
        if event[param] != values[key]:
            return None
    return record


class Effects:
    def __init__(self, roster, entries, groups):
        decoder = fx.Decoder(roster.build, roster.declared, roster.registry, roster.actors)
        by_id = defaultdict(list)
        for entry in entries:
            if entry["checkpoint_index"] is None:
                by_id[entry["values"]["EffectID"]].append(entry["entry_index"])
        self.calls = []
        self.by_entry = defaultdict(list)
        for rows in groups:
            first = rows[0][1]
            indices = sorted(idx for n in _numbers(rows) for idx in by_id.get(n, ()))
            record = dict(first_row_ordinal=rows[0][0], last_row_ordinal=rows[-1][0], entry_candidates=indices,
                          windows=[window(*pair) for pair in rows], event=None,
                          **{k: first[k] for k in fx.COORDINATES})
            try:
                record["event"] = _decode(decoder, rows)
                record["status"] = "decoded"
                for part, (_, r) in zip(record["windows"], rows, strict=True):
                    part["raw_bits_hex"] = r["raw_bits"].hex()
            except WireError as exc:
                record["status"] = str(exc)
            self.calls.append(record)
            # Even a rejected rival is evidence against uniqueness. A
            # damaged function name can still leave an intact RPC slot.
            functions = {(first["field_name"] or "").partition(".")[0]}
            if first["group_path"] == fx.CNC:
                functions.update(fn for fn in (fx.PLAY, fx.STOP) if first["handle"] in fx.ROUTES[fn][0])
            for index in indices:
                for fn in functions:
                    self.by_entry[index, fn].append(record)

    @classmethod
    def read(cls, export, roster, entries, *, collect=()):
        with closing(selected(export, roster, entries, collect=collect)) as groups:
            return cls(roster, entries, groups)

    def connect(self, entry, rule):
        index, values = entry["entry_index"], entry["values"]
        plays, stops = (self.by_entry[index, fn] for fn in (fx.PLAY, fx.STOP))
        nominal = math.ceil(values["InitialDuration"] * 128)
        link = dict(play_candidates=[p["first_row_ordinal"] for p in plays],
                    stop_candidates=[s["first_row_ordinal"] for s in stops],
                    play_row=None, stop_row=None, location=None, start_tick=None, start_difference=None,
                    stop_time=None, stop_tick=None, nominal_ticks=nominal, stop_difference=None)
        if rule is None or entry["checkpoint_index"] is not None or entry["invalidated_at"] is not None:
            return link
        play = _match(plays, entry, entry, entry["first_parent_ordinal"])
        if not play or play["event"]["container_path"] != rule.effect[0]:
            return link
        event = play["event"]
        link.update(play_row=play["first_row_ordinal"], location=event["vectors"][LOCATION])
        start = int(values["StartNetMovementTime"] * 128)
        if event["movement_time"] is not None:
            tick = int(event["movement_time"] * 128)
            link.update(start_tick=tick, start_difference=tick-start)
        end = entry["end"]
        stop = _match(stops, entry, end, end and end["parent_row_ordinal"])
        if (stop and stop["event"]["manager_net_guid"] == event["manager_net_guid"]
                and stop["first_row_ordinal"] > entry["first_parent_ordinal"]
                and stop["packet_id"] > entry["packet_id"] and stop["time_ms"] > entry["time_ms"]):
            clock = stop["event"]["movement_time"]
            link.update(stop_row=stop["first_row_ordinal"], stop_time=clock)
            if clock != -1.:
                tick = int(clock * 128)
                link.update(stop_tick=tick, stop_difference=tick-start-nominal)
        return link


def confirmed_refreshes(export, roster, population):
    """Require a live Guide source, three duration checks and two closed effects."""
    entries = population.entries
    candidates = [e for e in entries if "CausingActor" in e["inherited"]]
    if not candidates:
        return set()
    writes = {w["last_row_ordinal"]: w for w in population.writes if w["kind"] == "array"}
    effects = Effects.read(export, roster, entries)
    accepted = set()
    for fresh in candidates:
        ordinal = fresh["first_parent_ordinal"]
        departed = writes[ordinal]["state"]["departures"]
        if len(departed) != 1 or not fresh["end"]:
            continue
        old = entries[departed[0]]
        source = fresh["values"]["CausingActor"]
        if old["inherited"] or any(e["moves"] or e["causer_clear"] or e["config_path"] != GUIDE.config[0]
                                   for e in (old, fresh)):
            continue
        if any(not (actor := roster.actors.at(source, e)) or actor["class_path"] not in GUIDE.causers
               for e in (old, fresh)):
            continue
        start, end = writes[old["first_parent_ordinal"]], writes[fresh["end"]["parent_row_ordinal"]]
        if (start["delta"]["size"] != 1 or end["delta"]["size"] != 0
                or any(not w["duration"]["adjacent"] or not w["duration"]["max_equal"]
                       for w in (start, writes[ordinal], end))):
            continue
        first, second = (effects.connect(e, GUIDE) for e in (old, fresh))
        if not (first["start_difference"] == first["stop_difference"] == second["stop_difference"] == 0
                and first["start_tick"] == second["start_tick"] and second["play_row"] < first["stop_row"]):
            continue
        prior, play = (effects.by_entry[e["entry_index"], fx.PLAY][0] for e in (old, fresh))
        stop, = effects.by_entry[old["entry_index"], fx.STOP]
        if (old["packet_id"] < play["packet_id"] < stop["packet_id"]
                and prior["event"]["manager_net_guid"] == play["event"]["manager_net_guid"]):
            accepted.add(ordinal)
    return accepted
