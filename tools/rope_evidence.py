"""Match predicted rope records to independent main-stream observations.

Commands, interactions and GAS deltas can arrive on different packets.
Match each endpoint separately, preserving every candidate and raw window.
An endpoint coincidence alone never extends a GAS item through a gap.
"""
from __future__ import annotations

from collections import Counter, defaultdict
from contextlib import closing
from itertools import groupby

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import write_line
import continuous_effects as fx
from continuous_tracks import KEY
from effect_links import witness
from extract_continuous_effects import COLUMNS
import extract_gameplay_effects as gas
import extract_input_actions as actions
from force_modules import ROPE, ZIPLINE
import hold_interactions as users
from wire_bits import WireError, iter_selected, text_mask

PATHS = {
    ROPE: ("FXC_Ascender_OnRope_C", "Default__Debuff_RopeAscender_C"),
    ZIPLINE: ("FXC_AutoAscender_OnRope_C", "Default__Debuff_AutoZipline_C"),
}


def _selected(export, queries):
    keys = pa.array(sorted({(a << 32) | t for a, t in queries}), pa.uint64())
    groups = pa.array(sorted({fx.CNC, users.USER, *(g for g, _ in gas.ROUTES)}))

    def mask(batch):
        actor = pc.shift_left(pc.cast(batch.column("actor_net_guid"), pa.uint64()), 32)
        key = pc.add(actor, pc.cast(batch.column("time_ms"), pa.uint64()))
        return pc.and_(pc.is_in(key, keys), text_mask(batch, "group_path", pc.is_in, groups))

    probes = ["actor_net_guid", "time_ms", "group_path"]
    for i, row in iter_selected(export / "fields.parquet", COLUMNS, mask, probe_columns=probes):
        group = row["group_path"]
        if ((group == fx.CNC and row["handle"] in (0, 2)) or group == users.USER
                or (group, row["field_name"]) in gas.ROUTES):
            yield i, row


def _presses(export, manifest, starts, output, counts, reasons):
    if manifest["replay_build"] not in actions.BUILDS:
        return
    errors = Counter()
    for record in actions.observations(export, manifest, Counter(), errors):
        event = record["input"]
        if event is None:
            counts["input_errors"] += 1
            reasons[record["status"]] += 1
            write_line(output, {"kind": "input", "record": record})
            continue
        if event["tag"] != 10 or not event["pressed"] or event["code"] != 254:
            continue
        mapping, row = record["association"], record["identity"]
        if mapping["status"] != "mapped" or row["object_net_guid"] is not None:
            continue
        index = record["data_parameter"]["physical_row_ordinal"]
        linked = False
        for entry in starts.get(mapping["character_net_guid"], ()):
            point = entry["point"]
            if (0 <= point["time_ms"] - row["time_ms"] <= 200 and index < point["first"]
                    and row["packet_id"] <= point["packet_id"]):
                entry["presses"].append(index)
                linked = True
        if linked:
            write_line(output, {"kind": "input", "record": record})
    counts["input_errors"] += sum(errors.values())
    reasons.update(errors)


def _ticks(point, clock):
    if not point or not point.get("motion") or clock is None:
        return None
    return clock * 128 - point["motion"]["next"]["timestamp"]


def _travel(start, end):
    if not start or not end or not start.get("motion") or not end.get("motion"):
        return None
    a, b = start["motion"]["next"], end["motion"]["previous"]
    if a["physical_row_ordinal"] > b["physical_row_ordinal"] or a["timestamp"] > b["timestamp"]:
        return None
    return [b["pos_" + axis] - a["pos_" + axis] for axis in "xyz"]


class Evidence:
    def __init__(self):
        self.commands = defaultdict(list)
        self.changes = defaultdict(list)
        self.starts = defaultdict(list)
        self.deletions = defaultdict(list)
        self.inputs = {}

    def _command(self, rows, decoder):
        event = decoder.decode(rows)
        i, row = rows[0]
        self.commands[row["actor_net_guid"], row["time_ms"]].append((i, row["packet_id"], event))
        return event

    def _change(self, rows, decoder):
        event = users.user_values(rows, decoder.declared, decoder.registry, decoder.build)
        i, row = next((i, r) for i, r in rows if r["field_name"] == "ChangeId")
        actor = row["actor_net_guid"]
        opening = decoder.actors.at(actor, row)
        if not opening or opening["channel_index"] != row["channel_index"]:
            raise WireError("rope_user_actor")
        self.changes[actor, row["time_ms"], row["packet_id"]].append(i)
        return event

    def _delta(self, i, row, decoder, schema, actors):
        selected = {k: row[k] for k in gas.COLUMNS}
        record = gas.observation(selected, i, "fields", decoder.build, schema, decoder.registry, actors)
        delta = record["delta"]
        if delta is None:
            raise WireError(record["status"])
        a, t, obj = row["actor_net_guid"], row["time_ms"], row["object_net_guid"]
        for item in delta["changed_items"]:
            self.starts[a, t, item["definition_path"], item["context"]["causer_net_guid"]].append(
                (i, obj, item["replication_id"]))
        for rid in delta["deleted_replication_ids"]:
            self.deletions[a, t, obj, rid].append(i)
        return delta

    def read(self, export, manifest, decoder, points, output, counts, reasons):
        queries, starts = set(), defaultdict(list)
        for i, point in points.items():
            if point["event"]["kind"] == "predicted":
                actor = point["identity"]["actor_net_guid"]
                queries.add((actor, point["time_ms"]))
                if point["event"]["records"]:
                    entry = {"point": point, "presses": []}
                    starts[actor].append(entry)
                    self.inputs[i] = entry["presses"]
        if not starts:
            return
        _presses(export, manifest, starts, output, counts, reasons)
        schema = gas.schemas(export, manifest)[0].get(None)
        classes = {a: v["class_path"] for a, v in decoder.actors.opens.items() if a not in decoder.actors.conflicts}

        def record(kind, rows):
            counts["rope_witnesses"] += 1
            try:
                if kind == "effect":
                    value = self._command(rows, decoder)
                elif kind == "user":
                    value = self._change(rows, decoder)
                else:
                    value = self._delta(*rows[0], decoder, schema, classes)
                status = "decoded"
            except WireError as error:
                status, value = str(error), None
                reasons[status] += 1
                counts["rejected_rope_witnesses"] += 1
            write_line(output, {"kind": kind, "status": status, "value": value,
                                "parameters": [witness(r, i, None) for i, r in rows]})

        def identity(pair):
            return tuple(pair[1][k] for k in users.ID)

        with closing(_selected(export, queries)) as selected:
            for coords, section in groupby(selected, identity):
                if coords[-1] == fx.CNC:
                    for rows in fx.grouped(section, decoder.build):
                        record("effect", rows)
                elif coords[-1] == users.USER:
                    record("user", list(section))
                else:
                    for pair in section:
                        record("gas", [pair])

    def link(self, entry, points, counts):
        actor, t, end = entry["actor_net_guid"], entry["start_ms"], entry["end_ms"]
        start, clear = points.get(entry["start_row_ordinal"]), points.get(entry["clear_row_ordinal"])
        plays, stops, changes, effects = [], [], [], []
        stamp = stop_time = None
        if start:
            record = entry["record"]
            stamp, source = record["net_timestamp"], record["source_net_guid"]
            container, definition = PATHS[record["module_path"]]
            changes = self.changes.get((actor, t, start["packet_id"]), [])
            plays = [(i, p, e) for i, p, e in self.commands[actor, t] if e["function"] == fx.PLAY
                     and e["container_path"] == container and e["context_net_guid"] == source
                     and e["movement_time"] == stamp]
            if clear and len(plays) == 1:
                first, packet, play = plays[0]
                stops = [(j, e) for j, p, e in self.commands[actor, end] if e["function"] == fx.STOP
                         and j > first and p >= packet and all(play[k] == e[k] for k in KEY)]
                if len(stops) == 1:
                    stop_time = stops[0][1]["movement_time"]
            for i, obj, rid in self.starts[actor, t, definition, source]:
                deletions = [j for j in self.deletions[actor, end, obj, rid] if j > i] if clear else []
                effects.append({"change_row_ordinal": i, "delete_row_ordinals": deletions,
                                "object_net_guid": obj, "replication_id": rid})
        presses = self.inputs.get(entry["start_row_ordinal"], [])
        counts["rope_linked_plays"] += len(plays)
        counts["rope_linked_stops"] += len(stops)
        counts["rope_linked_changes"] += len(changes)
        counts["rope_linked_presses"] += len(presses)
        counts["rope_linked_effects"] += len(effects)
        counts["rope_linked_deletions"] += sum(len(e["delete_row_ordinals"]) for e in effects)
        return {**entry, "play_row_ordinals": [p[0] for p in plays], "stop_row_ordinals": [s[0] for s in stops],
                "change_row_ordinals": changes, "press_row_ordinals": presses, "gameplay_effects": effects,
                "start_minus_next_ticks": _ticks(start, stamp), "stop_minus_next_ticks": _ticks(clear, stop_time),
                "displacement_cm": _travel(start, clear)}
