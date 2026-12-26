"""Compare checkpoint NumResetsForRespawn, inventory and main reset calls.

Use a checkpoint-enabled export. Counters are local to a character actor.
A snapshot never advances a history. Main and checkpoint packets have
independent numbering, so a reset in the snapshot millisecond prevents a
comparison. A missing character counter is never interpreted as zero.
"""
from __future__ import annotations

from bisect import bisect_left
from collections import Counter, defaultdict
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, ndjson_files, report_hashes, run_report_cli, staged_output
import combat_stream
from continuous_values import scalar
from domain_report import CHECKPOINTS, Report, closed_counts, source_files
from extract_section_observations import CP_FIELDS
from inventory_slots import BUILDS, LEGACY
from life_calls import RESET
from life_history import FIRST, TIME, Index
import life_snapshots
from life_stream import Stream
from movement_evidence import checkpoint_registries
from replication_schema import read_declarations
from resource_respawns import BodySignals, DIRECT
from wire_bits import (PendingRows, WireError, check_typed_column, iter_selected,
                       require_field_clock, require_u32_keys, text_mask)

INPUTS = (*combat_stream.INPUTS, *CHECKPOINTS)
OUTPUTS = ("resets", "snapshots", "inventory", "rejections")
COUNTS = (*OUTPUTS, "rejected", "typed_snapshots", "reset_matches",
          "reset_disagreements", "reset_ties", "unmatched_actor", "invalid_history",
          "inventory_matches", "inventory_disagreements", "missing_inventory",
          "ambiguous_inventory", "inventory_without_character", "unpaired_zero_inventory")
MEMBER = "NumResetsForRespawn", 1094152307


def _handle(build):
    if build not in BUILDS:
        raise WireError("respawn_build")
    if build in LEGACY:
        return 58 if build.startswith("++Ares-Core+release-11.") else 60
    return 51


def _candidates(export, handle):
    paths = pa.array(sorted(DIRECT))

    def mask(batch):
        name = text_mask(batch, "field_name", pc.equal, MEMBER[0])
        checksum = pc.equal(batch["compatible_checksum"], MEMBER[1])
        group = text_mask(batch, "group_path", pc.is_in, paths)
        return pc.or_kleene(pc.or_kleene(name, checksum), pc.and_(group, pc.equal(batch["handle"], handle)))

    return iter_selected(export / "checkpoint_fields.parquet", CP_FIELDS, mask, require_columns=True,
                         probe_columns=["field_name", "compatible_checksum", "group_path", "handle"])


def _read(row, handle, declarations, actors):
    scope, group, actor = row["checkpoint_index"], row["group_path"], row["actor_net_guid"]
    declared = declarations.get(scope)
    if (not declared or group not in DIRECT or row["handle"] != handle
            or (row["field_name"], row["compatible_checksum"]) != MEMBER
            or declared.members.get(group, {}).get(handle) != MEMBER
            or declared.slots[group] <= handle):
        raise WireError("respawn_declaration")
    opened = actors[scope].at(actor, row)
    if (not actor or actor & 1 or not opened or opened["class_path"] != group
            or opened["channel_index"] != row["channel_index"] or row["object_net_guid"] is not None):
        raise WireError("respawn_actor")
    check_typed_column(row, "value_i64", "respawn_columns")
    value = scalar(row, "<i", "value_i64")
    if value < 0:
        raise WireError("negative_respawns")
    return value, opened["physical_row_ordinal"]


def _reject(report, source, ordinal, reason):
    report.emit("rejections", {"source": source, "physical_row_ordinal": ordinal, "status": reason})


def _history(export, roster, report):
    stream, signals = Stream(roster), BodySignals(roster)
    inventory = PendingRows(signals.life_mask())
    with closing(stream.references(export, inventory)) as references:
        for ref in references:
            if ref["status"] != "decoded":
                _reject(report, "references", ref["physical_row_ordinal"], ref["status"])
    resets, writes = [], []
    for call in stream.calls():
        if call["status"] != "decoded":
            _reject(report, "calls", FIRST(call), call["status"])
        elif call["function"] == RESET:
            item = {k: call[k] for k in ("first_row_ordinal", "last_row_ordinal", "time_ms", "packet_id", "target")}
            resets.append(item)
            report.emit("resets", item)
    for i, row in inventory:
        item = signals.observe(i, row)
        if item["status"] != "decoded":
            _reject(report, "main_inventory", i, item["status"])
        writes.append(item)
    return Index(resets, writes, invalid_from=stream.invalid_from)


def _compare(item, roster, index, inventory, counts):
    actor, t, value = item["actor_net_guid"], item["time_ms"], item["value"]
    resets = index.resets.get(actor, ())
    before = bisect_left(resets, t, key=TIME)
    if index.invalid_from is not None:
        counts["invalid_history"] += 1
    elif not life_snapshots._matches(roster, actor, item["class_path"], t):
        counts["unmatched_actor"] += 1
    elif before < len(resets) and TIME(resets[before]) == t:
        counts["reset_ties"] += 1
    else:
        item.update(main_reset_count=before, reset_agrees=value == before)
        if before:
            item.update(preceding_reset=FIRST(resets[before - 1]), preceding_reset_ms=TIME(resets[before - 1]))
        counts["reset_matches" if value == before else "reset_disagreements"] += 1

    peers = inventory.get((item["checkpoint_index"], actor, t), ())
    if len(peers) != 1:
        counts["ambiguous_inventory" if peers else "missing_inventory"] += 1
        return
    peer, = peers
    same = peer["value"] == value
    item.update(inventory_row_ordinal=peer["physical_row_ordinal"], inventory_value=peer["value"],
                inventory_agrees=same)
    counts["inventory_matches" if same else "inventory_disagreements"] += 1


def _snapshots(export, manifest, roster, index, report):
    inventory = defaultdict(list)
    for row in life_snapshots.read(export, manifest, roster, index):
        i = row["physical_row_ordinal"]
        if row["status"] != "decoded":
            _reject(report, "checkpoint_inventory", i, row["status"])
            continue
        item = {k: row[k] for k in ("checkpoint_index", "actor_net_guid", "time_ms", "physical_row_ordinal",
                                    "object_net_guid", "value", "main")}
        inventory[row["checkpoint_index"], row["actor_net_guid"], row["time_ms"]].append(item)
        report.emit("inventory", item)

    handle = _handle(roster.build)
    with closing(_candidates(export, handle)) as rows:
        selected = list(rows)
    keys = Counter()
    for i, row in selected:
        require_field_clock(i, row)
        require_u32_keys(i, row, "checkpoint_fields", "checkpoint_index", "actor_net_guid", "channel_index",
                         "handle", "compatible_checksum")
        keys[row["checkpoint_index"], row["actor_net_guid"]] += 1
    declarations = read_declarations(export, manifest, DIRECT)
    _, actors = checkpoint_registries(export, {scope for scope, _ in keys})
    seen = set()
    counts = report.counts
    for i, row in selected:
        scope, actor, t = row["checkpoint_index"], row["actor_net_guid"], row["time_ms"]
        try:
            if keys[scope, actor] != 1:
                raise WireError("repeated_counter")
            value, opening = _read(row, handle, declarations, actors)
        except WireError as error:
            _reject(report, "checkpoint_character", i, str(error))
            continue
        item = {"checkpoint_index": scope, "physical_row_ordinal": i, "actor_net_guid": actor,
                "class_path": row["group_path"], "handle": handle, "actor_open_ordinal": opening,
                "time_ms": t, "packet_id": row["packet_id"], "value": value, "main_reset_count": None,
                "preceding_reset": None, "preceding_reset_ms": None, "reset_agrees": None,
                "inventory_value": None, "inventory_row_ordinal": None, "inventory_agrees": None}
        seen.add((scope, actor, t))
        counts["typed_snapshots"] += row["value_i64"] is not None
        _compare(item, roster, index, inventory, counts)
        report.emit("snapshots", item)
    for key in inventory.keys() - seen:
        counts["inventory_without_character"] += len(inventory[key])
        counts["unpaired_zero_inventory"] += sum(r["value"] == 0 for r in inventory[key])


def write(export, stage):
    manifest = load_manifest(export)
    roster = combat_stream.roster(export, manifest)
    with ndjson_files(stage, OUTPUTS) as files:
        report = Report(files, COUNTS)
        index = _history(export, roster, report)
        _snapshots(export, manifest, roster, index, report)
    return {"schema_version": 1, "replay_build": roster.build, "counts": closed_counts(report.counts, COUNTS),
            "rejection_reasons": report.reasons, **report_hashes(stage, source_files(__file__))}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".respawn-counts-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "respawn count", argv)


if __name__ == "__main__":
    raise SystemExit(main())
