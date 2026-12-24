"""Read armor ownership, section life, damage and plasma regeneration.

Requires an export with checkpoints. Each selected wire window survives
rejection. Checkpoints never extend the main stream's history.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from contextlib import ExitStack
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from armor_history import History
import armor_sections as sections
import armor_wire as wire
from atomic_io import sha256_file as sha, staged_output
from effect_links import witness, write_line
from extract_gameplay_effects import INPUTS
from extract_section_observations import CP_FIELDS, FIELDS
from movement_evidence import Actors, checkpoint_registries
from recovered_rpcs import Schema
from replication_schema import read_declarations
import rpc_signatures as sig
from wire_bits import WireError, iter_selected, load_net_guids, text

OUTPUTS = ("observations", "damage", "ownership", "changes", "pool_steps", "markers")
SOURCES = ("extract_armor.py", "armor_wire.py", "armor_history.py", "armor_sections.py", "force_damage.py",
           "extract_section_observations.py", "extract_gameplay_effects.py", "movement_evidence.py",
           "continuous_values.py", "effect_links.py", "inventory_slots.py", "replication_schema.py",
           "rpc_signatures.py", "state_rpc_signatures.py", "recovered_rpcs.py", "atomic_io.py", "wire_bits.py")
COUNTS = (
    "main_rows", "snapshot_rows", "prevent_death_rows", "observations", "decoded", "rejected",
    "preserved", "native_body", "native_parameters", "native_property", "property", "item_call",
    "clear_owner", "set_owner", "set_life", "omitted_life", "owner", "instigator", "alive", "last_owner",
    "pool", "regen_start", "regen_end", "pool_depleted", "shield_depleted", "break", "force_pool",
    "omitted_force_pool", "snapshot_life", "snapshot_native_property",
    "damage_rows", "damage_windows", "rejected_damage", "damage_no_array", "other_sections",
    "null_elements", "armor_elements", "damage_sum_agrees", "damage_sum_different",
    "ownership", "same_tick_command", "same_tick_pair", "plus_2s_command", "changes", "corroborated_changes",
    "pool_steps", "pool_initial", "pool_agrees", "pool_different", "pool_no_life_write", "pool_unknown_prior",
    "pool_no_pool_write", "multiple_life_writes", "echoes", "markers", "break_damage", "shield_depleted_damage",
    "plus_2s_break_damage", "plus_2s_shield_depleted_damage",
)
PHOENIX = "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C"


def _source(export, checkpoint):
    fixed = pa.array([wire.BASIC, wire.NATIVE, sig.ARMOR,
                      *(path + sig.CNC for path in (wire.BASIC, wire.NATIVE, *wire.ITEMS))])
    items = pa.array(sorted(wire.ITEMS))
    names = pa.array(["Owner", "Instigator", "CurrentRegenPool"])
    handles = pa.array([11, 13, 14, 15])
    damage = pa.array(sorted(sections.NAMES))

    def mask(batch):
        group, name = text(batch, "group_path"), text(batch, "field_name")
        member = pc.or_(pc.is_in(batch.column("handle"), handles), pc.is_in(name, names))
        keep = pc.or_(pc.is_in(group, fixed), pc.and_(pc.is_in(group, items), member))
        if not checkpoint:
            keep = pc.or_(keep, pc.and_(pc.equal(group, sections.CNC), pc.is_in(name, damage)))
        return keep

    table = "checkpoint_fields" if checkpoint else "fields"
    return iter_selected(export / (table + ".parquet"), CP_FIELDS if checkpoint else FIELDS, mask,
                         probe_columns=["group_path", "field_name", "handle"])


def _readers(export, manifest, snapshots):
    declared = read_declarations(export, manifest, wire.PATHS | sections.PATHS)
    scope_ids = {row["checkpoint_index"] for _, row in snapshots}
    if None in scope_ids:
        raise ValueError("missing checkpoint index")
    guids, actors = checkpoint_registries(export, scope_ids)
    guids[None] = load_net_guids(export, "path", "outer_net_guid")
    actors[None] = Actors.read(export)
    main_slots = defaultdict(set)
    for key, scope in declared.items():
        if key is not None:
            for name, count in scope.slots.items():
                main_slots[name].add(count)
    readers = {}
    for key in guids:
        scope = declared.get(key)
        sizes = {} if scope is None else {name: {count} for name, count in scope.slots.items()}
        schema = Schema(manifest["replay_build"], scope.members if scope else {}, main_slots if key is None else sizes)
        readers[key] = wire.Decoder(schema, guids[key], actors[key], checkpoint=key is not None)
    return readers


def _prevent_death(reader, row):
    if row["group_path"] != wire.NATIVE:
        return False
    actor = row["actor_net_guid"]
    if reader.registry.get(row["object_net_guid"]) != (sig.PREVENT, actor):
        return False
    opened = reader.actors.at(actor, row)
    return (opened and opened["class_path"] == PHOENIX and opened["channel_index"] == row["channel_index"])


def _record(file, rows, event, status):
    i, first = rows[0]
    index = first.get("checkpoint_index")
    write_line(file, {"physical_row_ordinal": i, "population": "checkpoint_fields" if index is not None else "fields",
                      "checkpoint_index": index, "checkpoint_id": first.get("checkpoint_id"),
                      "status": status, "event": event, "parameters": [witness(r, j, None) for j, r in rows]})


def _observations(source, readers, history, file, counts, reasons):
    previous = None
    for rows in wire.grouped(source):
        first = rows[0][1]
        index = first.get("checkpoint_index")
        reader = readers[index]
        if _prevent_death(reader, first):
            counts["prevent_death_rows"] += len(rows)
            continue
        counts["snapshot_rows" if index is not None else "main_rows"] += len(rows)
        counts["observations"] += 1
        try:
            event, status = reader.decode(rows, previous=previous), "decoded"
        except WireError as error:
            status, event = str(error), None
            counts["rejected"] += 1
            reasons[status] += 1
        previous = rows[0] if event and event["kind"] == "force_pool" else None
        if event:
            counts["decoded"] += 1
            kind = event["kind"]
            if index is None:
                counts[kind] += 1
                counts[event["source"]] += 1
                if kind in ("set_life", "force_pool") and event["value"] is None:
                    counts["omitted_life" if kind == "set_life" else "omitted_force_pool"] += 1
            else:
                counts["snapshot_life"] += kind == "life"
                counts["snapshot_native_property"] += event["source"] == "native_property"
        if index is None:
            history.observe(rows, event)
        _record(file, rows, event, status)


def _damage(source, reader, history, file, counts, reasons):
    for rows in sections.grouped(source):
        counts["damage_windows"] += 1
        counts["damage_rows"] += len(rows)
        try:
            event, status = sections.decode(reader, rows), "decoded"
        except WireError as error:
            status, event = str(error), None
            counts["rejected_damage"] += 1
            reasons[status] += 1
        if event:
            counts["null_elements"] += event["null_element"] is not None
            if event["array_row_ordinal"] is None:
                counts["damage_no_array"] += 1
            elif event["armor"] is None:
                counts["other_sections"] += 1
            else:
                counts["armor_elements"] += 1
                residual = event["damage_residual"]
                if residual is not None:
                    counts["damage_sum_agrees" if abs(residual) <= 1e-4 else "damage_sum_different"] += 1
        history.damage(rows, event)
        _record(file, rows, event, status)


def _report(history, files, counts):
    for name, row in history.reports():
        counts[name] += 1
        if name == "ownership":
            counts["same_tick_command"] += bool(row["command_row_ordinals"])
            counts["plus_2s_command"] += bool(row["plus_2s_command_row_ordinals"])
            counts["same_tick_pair"] += bool(row["pairs"])
        elif name == "changes":
            counts["corroborated_changes"] += row["corroborated"]
        elif name == "pool_steps":
            counts["pool_" + row["status"]] += 1
            counts["multiple_life_writes"] += len(row["life_writes"]) > 1
            counts["echoes"] += sum(len(w["echo_row_ordinals"]) for w in row["life_writes"])
        elif row["kind"] in ("break", "shield_depleted"):
            counts[row["kind"] + "_damage"] += bool(row["depleting_damage_row_ordinals"])
            counts["plus_2s_" + row["kind"] + "_damage"] += bool(row["plus_2s_depleting_damage_row_ordinals"])
        write_line(files[name], row)


def write(export, stage):
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    counts, reasons = Counter(dict.fromkeys(COUNTS, 0)), Counter()
    history = History()
    snapshots = list(_source(export, True))
    readers = _readers(export, manifest, snapshots)
    damage = []

    def items():
        for i, row in _source(export, False):
            if row["group_path"] == sections.CNC:
                damage.append((i, row))
            else:
                yield i, row

    with ExitStack() as stack:
        files = {name: stack.enter_context((stage / (name + ".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for name in OUTPUTS}
        _observations(items(), readers, history, files["observations"], counts, reasons)
        _observations(snapshots, readers, history, files["observations"], counts, reasons)
        _damage(damage, readers[None], history, files["damage"], counts, reasons)
        _report(history, files, counts)
    return {"schema_version": 1, "replay_build": manifest["replay_build"], "counts": counts,
            "rejection_reasons": reasons,
            "output_sha256": {path.name: sha(path) for path in stage.glob("*.ndjson")},
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in SOURCES}}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".armor-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir)
    except (OSError, ValueError, TypeError, KeyError, pa.ArrowException) as error:
        print(f"armor: {error}", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(doc[key], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    raise SystemExit(main())
