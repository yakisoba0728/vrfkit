"""Interleave public timeline, actor lifecycle, property and RPC events by packet."""
from __future__ import annotations

import json
import math
from collections import deque
from dataclasses import dataclass
from functools import lru_cache
from operator import itemgetter

from ..parquet.bundle_packets import (FIELD_COLUMNS, EventPlan, first_parameters, group_rows, load_fields, packet_order,
                                      packet_windows, write_events)
from ..parquet.bundle_payloads import (COMBAT_REPORT_GROUP, SHOT, TAG_GROUP, declared_names, property_payload,
                                       rpc_events, to_package_path)
from ..parquet.bundle_shots import ShotContext, f32_shortest, load_net_guids
from ..parquet.events import EVENT_LAYOUTS
from ..parquet.reader import projected_file, require_projection
from ..wire import ACTOR_COORDINATES, InputError, is_u32, require_u32_keys

LIFECYCLE = {"open": "actor_spawned", "dormant": "actor_dormant", "close": "actor_closed"}
ACTOR_PATHS = ("event", "class_path", "archetype_path")
LOCATION = ("x", "y", "z")
ROTATION = ("pitch", "yaw", "roll")
ACTORS = (*ACTOR_COORDINATES, *ACTOR_PATHS, *("spawn_" + axis for axis in (*LOCATION, *ROTATION)))
TIMELINE = ("group", "time1", "time2", "word0", "word1", "payload_tag", "payload_name", "payload_seconds")
FIELD_BATCH_ROWS = 65536
ENCODE = json.JSONEncoder(ensure_ascii=True, separators=(",", ":")).encode
FINITE = json.JSONEncoder(ensure_ascii=True, separators=(",", ":"), allow_nan=False).encode


@dataclass(slots=True)
class Counts:
    field_rows: int = 0
    unresolved_cnc_rows: int = 0
    net_guid_rows_read: int = 0
    events_written: int = 0
    time_ms_regressions: int = 0
    timeline_rows_read: int = 0
    timeline_written: int = 0
    shots: int = 0
    resolved_weapons: int = 0


def _event_json(value, tally):
    try:
        return FINITE(value)
    except ValueError:
        # The v2 adapter explicitly accounts for nonfinite legacy event tokens.
        text = ENCODE(value)
        invalid = []
        json.loads(text, parse_constant=invalid.append)
        tally.bump("non_finite_event_values", len(invalid))
        return text


def _server(source, reader):
    records = []
    for i, row in source.events(columns=TIMELINE):
        require_u32_keys(i, row, "events", "time1", "time2")
        label, time = row["group"], row["time1"]
        if not isinstance(label, str):
            raise InputError("invalid timeline group")
        out = dict(type="server_timeline_event", time_ms=time, time2_ms=row["time2"], event_group=label)
        layout = EVENT_LAYOUTS.get(label)
        if layout:
            count, tag, name = layout
            for j in range(count):
                key = f"word{j}"
                if row[key] is not None:
                    require_u32_keys(i, row, "events", key)
                    out[key] = row[key]
            seconds = row["payload_seconds"]
            if (row["time2"] == time and is_u32(row["payload_tag"]) and row["payload_tag"] == tag
                    and row["payload_name"] == name and type(seconds) is float and math.isfinite(seconds)
                    and abs(seconds * 1000 - time) <= 1.001):
                out.update(payload_tag=tag, payload_name=name, payload_seconds=f32_shortest(seconds))
        records.append((time, ENCODE(out)))
    monotone, packets = packet_order(reader, batch_size=FIELD_BATCH_ROWS, times=[r[0] for r in records])
    events = [(p, *r) for p, r in zip(packets, records, strict=True)]
    return monotone, deque(sorted(events, key=itemgetter(0)))


def _axes(row, keys):
    values = {k: f32_shortest(row["spawn_" + k]) for k in keys}
    return values if any(v is not None for v in values.values()) else None


def _actors(source, tally):
    classes, entries = {}, []
    for i, row in source.records("actors", ACTORS, text=ACTOR_PATHS):
        require_u32_keys(i, row, "actors", *ACTOR_COORDINATES)
        actor, name = row["actor_net_guid"], row["event"]
        if name not in LIFECYCLE:
            tally.bump("unknown_actor_lifecycle_events")
        event = dict(type=LIFECYCLE.get(name, "actor_lifecycle_unknown"), time_ms=row["time_ms"],
                     actor_net_guid=actor, channel=row["channel_index"])
        if name == "open":
            path = row["class_path"]
            if path:
                classes.setdefault(actor, path)
            event.update(replication_class_path=to_package_path(path) if path else None,
                         archetype_path=row["archetype_path"], location=_axes(row, LOCATION),
                         rotation=_axes(row, ROTATION))
        else:
            event["actor_event"] = name
        entries.append((row["packet_id"], row["time_ms"], _event_json(event, tally)))
    return classes, deque(sorted(entries, key=itemgetter(0)))


def _properties(plan, fields, groups, labels, tally):
    import numpy as np

    first = groups.first_rows()
    start = memoryview(first)
    one = memoryview(groups.sizes() == 1)
    flat = memoryview(~groups.any_row(~np.frombuffer(fields.flat_number, bool)))
    quote = lru_cache(maxsize=4096)(ENCODE)

    def event(slot):
        row = start[slot]
        path = fields.group_names[fields.group_id[row]]
        numeric = flat[slot] and COMBAT_REPORT_GROUP not in path
        if numeric and one[slot]:
            value = fields.typed[row]
            finite = type(value) is int or type(value) is float and math.isfinite(value)
            token = repr(value) if finite else _event_json(value, tally)
            payload = "{" + quote(fields.field_name[row]) + ":" + token + "}"
        else:
            indices = groups.rows_of(slot)
            if numeric:
                values = {fields.field_name[i]: fields.typed[i] for i in indices}
                if len(values) != len(indices):
                    tally.bump("property_key_collisions", len(indices) - len(values))
            else:
                values = property_payload(fields, indices, tally, path, labels)
            payload = _event_json(values, tally)
        actor, obj = fields.actor[row], fields.obj[row]
        return ('{"type":"export_group_received","time_ms":' + str(fields.time_ms[row]) +
                ',"export_group_path":' + quote(path) + ',"actor_net_guid":' + str(actor) +
                ',"object_net_guid":' + str(actor if obj < 0 else obj) + ',"payload":' + payload + "}")

    plan.add_source(event, np.asarray(fields.packet_id)[first], np.asarray(fields.time_ms)[first])


def _functions(plan, fields, groups, ctx, counts, tally):
    import numpy as np

    named = groups.any_row(np.frombuffer(fields.named, bool))
    sizes = groups.sizes()
    tally.bump("unnamed_rpc_rows", int(sizes[~named].sum()))
    tally.bump("unnamed_rpc_invocations", int((~named).sum()))
    ids = np.flatnonzero(named)
    first = groups.first_rows()[ids]
    start = memoryview(first)
    one = memoryview(sizes[ids] == 1)
    quote = lru_cache(maxsize=4096)(ENCODE)

    def event(slot):
        row = start[slot]
        name = fields.field_name[row]
        # A single bare function without typed or raw data has no parameters.
        # Shot invocations always need the effect decoder and its loss counters.
        if (one[slot] and name and "." not in name and name != SHOT
                and fields.typed[row] is None and fields.raw_bits[row] is None and not fields.multiple[row]):
            shot, payload = None, None
        else:
            shot, name, payload = rpc_events(fields, groups.rows_of(ids[slot]), ctx, tally)
            if name is None:
                raise InputError("lost RPC name")
        obj = fields.obj[row]
        body = "null" if payload is None else _event_json(payload, tally)
        rpc = ('{"type":"rpc_received","time_ms":' + str(fields.time_ms[row]) +
               ',"function_name":' + quote(name) + ',"actor_net_guid":' + str(fields.actor[row]) +
               ',"object_net_guid":' + ("null" if obj < 0 else str(obj)) + ',"payload":' + body + "}")
        if shot is None:
            return rpc
        counts.shots += 1
        counts.events_written += 1
        counts.resolved_weapons += shot["shot"]["equippable"] is not None
        return _event_json(shot, tally) + "\n" + rpc

    plan.add_source(event, np.asarray(fields.packet_id)[first], np.asarray(fields.time_ms)[first])


def _columns(reader):
    import pyarrow as pa

    columns = FIELD_COLUMNS
    if "compatible_checksum" in reader.schema_arrow.names:
        columns += ("compatible_checksum",)
    require_projection(reader, columns)
    for key, accepts in (("value_i64", pa.types.is_integer), ("value_f64", pa.types.is_floating),
                         ("value_bool", pa.types.is_boolean)):
        kind = reader.schema_arrow.field(key).type
        if pa.types.is_dictionary(kind):
            kind = kind.value_type
        if not pa.types.is_null(kind) and not accepts(kind):
            raise InputError("invalid value column type " + key)
    return columns


def write(source, folder, tally) -> Counts:
    outer, names, rows = load_net_guids(source)
    classes, actors = _actors(source, tally)
    counts = Counts(net_guid_rows_read=rows)
    labels = declared_names(source.info, include_tags=True)
    ctx = ShotContext(labels.pop(TAG_GROUP, {}), outer, names, classes)
    registry, previous = {}, None
    first = first_parameters(source.info)
    with projected_file(source.table("fields"), text_columns=("group_path", "field_name", "value_str")) as reader, \
            (folder / "events.ndjson").open("x", encoding="utf-8", newline="\n") as handle:
        projection = _columns(reader)
        monotone, timeline = _server(source, reader)
        counts.timeline_rows_read = len(timeline)
        for chunks, through in packet_windows(reader, projection, FIELD_BATCH_ROWS, monotone):
            fields = load_fields(chunks, registry)
            if monotone:
                chunks.clear()
            props, calls, hidden = group_rows(fields, first)
            counts.field_rows += fields.n_rows
            counts.unresolved_cnc_rows += hidden
            plan = EventPlan()
            plan.add_encoded(actors, through)
            _properties(plan, fields, props, labels, tally)
            _functions(plan, fields, calls, ctx, counts, tally)
            plan.add_encoded(timeline, through, counts)
            n, regressions, previous = write_events(plan, handle, previous)
            counts.events_written += n
            counts.time_ms_regressions += regressions
            del plan, props, calls, fields
    if counts.shots and not ctx.tag_table:
        tally.bump("empty_gameplay_tag_table")
    tally.bump("events_time_ms_regressions", counts.time_ms_regressions)
    return counts
