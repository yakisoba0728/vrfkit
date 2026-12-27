"""Read blind writes, keeping each checkpoint in its own population."""
from __future__ import annotations

from contextlib import closing, nullcontext
from dataclasses import dataclass

import pyarrow.compute as pc

from blind_assets import resolve
from blind_history import History
from blind_manager import ARRAY, GROUP, LONGEST, Decoder, shape_issue
from combat_reports import COORDS
from movement_evidence import snapshot_evidence
from replication_schema import Declarations
from wire_bits import WireError, iter_selected, text_mask

COLUMNS = [*COORDS, "field_name", "handle", "compatible_checksum", "bit_count", "raw_bits",
           "value_i64", "value_bool", "value_f64", "value_str"]


@dataclass
class Population:
    writes: list
    entries: list


def _by_name(name):
    return pc.or_kleene(pc.starts_with(name, ARRAY), pc.equal(name, LONGEST))


def manager_mask(batch):
    return pc.or_kleene(text_mask(batch, "group_path", pc.equal, GROUP),
                        text_mask(batch, "field_name", _by_name))


def _groups(rows):
    group = []
    for i, row in rows:
        longest = row["field_name"] == LONGEST or row["handle"] == 13
        if group and (longest or i != group[-1][0] + 1
                      or row.get("checkpoint_index") != group[-1][1].get("checkpoint_index")):
            yield "array", group
            group = []
        if longest:
            yield "longest", [(i, row)]
        else:
            group.append((i, row))
            if row["field_name"] == ARRAY:
                yield "array", group
                group = []
    if group:
        yield "array", group


def _window(i, row):
    # A rejected name or group could be unrelated. Preserve the coordinates
    # of every original window without copying arbitrary field payloads.
    return {"physical_row_ordinal": i, **{k: row.get(k) for k in (
        "checkpoint_index", *COORDS, "field_name", "handle", "compatible_checksum", "bit_count")}}


def _same(a, b):
    return (a["checkpoint_index"] == b["checkpoint_index"] and all(a[k] == b[k] for k in COORDS)
            and a["last_row_ordinal"] + 1 == b["first_row_ordinal"])


def _compare(writes):
    latest = {}
    for pos, write in enumerate(writes):
        key = tuple(write[k] for k in ("checkpoint_index", "actor_net_guid", "object_net_guid", "channel_index"))
        if write["kind"] == "longest":
            latest[key] = write
            continue
        if write["status"] != "decoded":
            latest.pop(key, None)
            continue
        adjacent = (pos + 1 < len(writes) and writes[pos+1]["kind"] == "longest"
                    and _same(write, writes[pos+1]))
        duration = writes[pos+1] if adjacent else latest.get(key)
        if (duration and (duration["status"] != "decoded" or duration["time_ms"] > write["time_ms"]
                          or duration["packet_id"] > write["packet_id"])):
            duration = None
        value = duration and duration["value"]
        state = write["state"]
        write["duration"] = {"adjacent": adjacent, "row_ordinal": duration and duration["last_row_ordinal"],
                             "value": value, "max_equal": value == state["max_initial"] if duration else None,
                             "expiry_equal": value == state["latest_expiry_initial"] if duration else None}


def read(rows, build, scopes, registries, actors):
    histories, decoders, writes = {}, {}, []
    for kind, batch in _groups(rows):
        i, row = batch[-1]
        scope = row.get("checkpoint_index")
        record = {**{k: row[k] for k in COORDS}, "kind": kind, "checkpoint_index": scope,
                  "first_row_ordinal": batch[0][0], "last_row_ordinal": i,
                  "windows": [_window(*pair) for pair in batch]}
        writes.append(record)
        try:
            if scope not in decoders:
                if scope not in scopes or scope not in registries or scope not in actors:
                    raise WireError("blind_scope")
                decl = scopes[scope]
                decoders[scope] = Decoder(build, decl.members, registries[scope], actors[scope],
                                          checkpoint_index=scope, slots=decl.slots.get(GROUP))
                histories[scope] = History(scope)
            decoder = decoders[scope]
            if kind == "longest":
                record["value"] = decoder.duration(row)
            else:
                delta = record["delta"] = decoder.array(batch)
                issue = shape_issue(delta["size"], delta["writes"], delta["extra_zero"], build=build)
                record["array_shape"] = issue or "measured"
                if issue:
                    raise WireError(issue)
                record["state"] = histories[scope].apply(i, row, delta)
            record.update(status="decoded", raw_bits_hex=row["raw_bits"].hex())
        except WireError as error:
            record["status"] = str(error)
            if kind == "array":
                for _, part in batch:
                    history = histories.get(part.get("checkpoint_index"))
                    if history:
                        history.reject(i, part)
    _compare(writes)
    return Population(writes, [entry for history in histories.values() for entry in history.entries])


def _configured(population, registries):
    for entry in population.entries:
        scope = entry["checkpoint_index"]
        try:
            rule = resolve(registries[scope], entry["values"]["BlindConfig"])
            entry.update(status="decoded", config_path=rule.config[0], config_package=rule.config[1])
        except WireError as exc:
            entry.update(status=str(exc), config_path=None, config_package=None)
    return population


def main_stream(export, roster, *, rows=None):
    source = nullcontext(rows) if rows is not None else closing(iter_selected(
        export / "fields.parquet", COLUMNS, manager_mask, probe_columns=["group_path", "field_name"]))
    registries = {None: roster.registry}
    with source as stream:
        population = read(stream, roster.build, {None: Declarations(roster.declared)}, registries, {None: roster.actors})
    return _configured(population, registries)


def checkpoints(export, manifest):
    rows = list(iter_selected(export / "checkpoint_fields.parquet", [*COLUMNS, "checkpoint_index", "checkpoint_id"],
                              manager_mask, probe_columns=["group_path", "field_name"]))
    if not rows:
        return Population([], [])
    declared, registries, actors = snapshot_evidence(export, manifest, {GROUP}, rows)
    return _configured(read(rows, manifest["replay_build"], declared, registries, actors), registries)
