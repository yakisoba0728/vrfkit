"""Read footstep and jump calls with their actual emitting actors.

Preserve every selected field window. Link independently observed equipment,
jump inputs and neighboring movement samples when available. A sound effect
does not establish who could hear it or that a player controlled its source.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from itertools import groupby
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import sha256_file as sha, staged_output
from effect_links import write_line
import extract_input_actions as actions
from inventory_slots import INVENTORY, SHIFTED, reference
from movement_evidence import Actors, Movement
import movement_effects as wire
from replication_schema import main_declarations
from wire_bits import WireError, iter_selected, load_net_guids, text

EQUIP = "NewCurrentEquippable"
INPUTS = ("manifest.json", "actors.parquet", "net_guids.parquet", "fields.parquet", "movement.parquet")
COUNTS = ("parameter_rows", "calls", "decoded", "rejected", "with_movement", "yaw_matches_next",
          "launch_upward", "land_transition", "jump_with_press", "invalid_equipment", "equipment_matches",
          "equipment_differs", "later_equipment_matches", "later_equipment_differs",
          "input_errors", "unresolved_presses")


def _presses(export, manifest, counts):
    presses = defaultdict(list)
    if manifest["replay_build"] not in actions.BUILDS:
        return presses
    reasons = Counter()
    for record in actions.observations(export, manifest, Counter(), reasons):
        event = record["input"]
        if not event:
            counts["input_errors"] += 1
        elif event["tag"] == 3 and event["pressed"]:
            mapped, source = record["association"], record["identity"]
            if mapped["status"] != "mapped" or source["object_net_guid"] is not None:
                counts["unresolved_presses"] += 1
                continue
            key = (mapped["character_net_guid"], source["time_ms"], source["actor_net_guid"], source["channel_index"])
            presses[key].append(record)
    counts["input_errors"] += sum(reasons.values())
    return presses


def _equipment(row, index, build, declared, registry):
    actor = row["actor_net_guid"]
    handle = 22 if build in SHIFTED else 21
    if (row["group_path"] != INVENTORY or row["handle"] != handle
            or row["compatible_checksum"] != 3387035138
            or declared.get(INVENTORY, {}).get(handle) != (EQUIP, 3387035138)
            or registry.get(row["object_net_guid"]) != ("InventoryComponent", actor)):
        raise WireError("inventory_identity")
    item = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
    return {"physical_row_ordinal": index, "actor_net_guid": actor, "component_net_guid": row["object_net_guid"],
            "item_net_guid": item, "packet_id": row["packet_id"], "time_ms": row["time_ms"],
            "raw_bits_hex": row["raw_bits"].hex(), "bit_count": row["bit_count"]}


def _fields(export):
    def mask(batch):
        names, groups = text(batch, "field_name"), text(batch, "group_path")
        routed = pc.and_(pc.equal(groups, wire.CNC), pc.equal(batch.column("handle"), 2))
        calls = pc.or_kleene(routed, pc.starts_with(names, wire.CALL))
        return pc.or_kleene(calls, pc.equal(names, EQUIP))

    columns = [*actions.COLUMNS, "value_f64", "value_str"]
    return iter_selected(export / "fields.parquet", columns, mask)


def _calls(fields, decoder, declared, equipment, counts):
    pending = []
    for index, row in fields:
        name = row["field_name"]
        update = name == EQUIP and row["group_path"] != wire.CNC
        if pending and (index != pending[-1][0] + 1 or name == wire.HEAD or update):
            yield pending
            pending = []
        if update:
            actor = row["actor_net_guid"]
            equipment.pop(actor, None)
            try:
                equipment[actor] = _equipment(row, index, decoder.build, declared, decoder.registry)
            except WireError:
                counts["invalid_equipment"] += 1
        else:
            counts["parameter_rows"] += 1
            pending.append((index, row))
    if pending:
        yield pending


def _window(i, row, first):
    raw = row["raw_bits"]
    return {"physical_row_ordinal": i, "field_name": row["field_name"], "handle": row["handle"],
            "compatible_checksum": row["compatible_checksum"], "bit_count": row["bit_count"],
            "raw_bits_hex": raw.hex() if raw is not None else None,
            **{k: row[k] for k in actions.COORDINATES if row[k] != first[k]}}


def _report(rows, decoder, movement, equipment, presses, counts):
    first = rows[0][1]
    result = {"identity": {k: first[k] for k in actions.COORDINATES},
              "parameters": [_window(i, r, first) for i, r in rows],
              "event": None, "movement": None, "equipment": None, "later_equipment": None, "jump_presses": []}
    try:
        event = decoder.decode(rows)
    except WireError as error:
        return {**result, "status": str(error)}
    result.update(status="decoded", event=event)
    actor, item = event["actor_net_guid"], event["equippable_net_guid"]
    previous = equipment.get(actor)
    if (previous and item is not None and previous["packet_id"] <= first["packet_id"]
            and previous["time_ms"] <= first["time_ms"]):
        matches = item == previous["item_net_guid"]
        result["equipment"] = {**previous, "matches": matches}
        counts["equipment_matches" if matches else "equipment_differs"] += 1
    if event["emitter_kind"] != "character":
        return result
    if event["kind"] == "jump_launch":
        key = (actor, first["time_ms"], first["actor_net_guid"], first["channel_index"])
        result["jump_presses"] = presses.get(key, [])
        counts["jump_with_press"] += bool(result["jump_presses"])
    pair = result["movement"] = movement.effect(event, first)
    if pair:
        counts["with_movement"] += 1
        counts["yaw_matches_next"] += pair["yaw_matches_next"]
        counts["launch_upward"] += event["kind"] == "jump_launch" and pair["upward_transition"]
        counts["land_transition"] += event["kind"] == "jump_land" and pair["landing_transition"]
    return result


def _reports(export, decoder, declared, motion, presses, counts):
    equipment = {}
    for time, fields in groupby(_fields(export), key=lambda entry: entry[1]["time_ms"]):
        # Serialize the preceding observation before applying the next
        # update. Keep only this tick to also expose its last later write.
        tick = [_report(rows, decoder, motion, equipment, presses, counts)
                for rows in _calls(fields, decoder, declared, equipment, counts)]
        for obs in tick:
            event = obs["event"]
            if event and event["equippable_net_guid"] is not None:
                last = equipment.get(event["actor_net_guid"])
                if (last and last["time_ms"] == time and last["packet_id"] >= obs["identity"]["packet_id"]
                        and last["physical_row_ordinal"] > obs["parameters"][-1]["physical_row_ordinal"]):
                    matches = last["item_net_guid"] == event["equippable_net_guid"]
                    obs["later_equipment"] = {**last, "matches": matches}
                    counts["later_equipment_matches" if matches else "later_equipment_differs"] += 1
            yield obs


def write(export, stage):
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    declared = main_declarations(manifest)
    registry = load_net_guids(export, "path", "outer_net_guid")
    decoder = wire.Decoder(manifest["replay_build"], declared, registry, Actors.read(export))
    counts = Counter(dict.fromkeys(COUNTS, 0))
    kinds, emitters, reasons = Counter(), Counter(), Counter()
    presses = _presses(export, manifest, counts)
    motion = Movement.read(export)
    out = stage / "effects.ndjson"
    with out.open("w", encoding="utf-8", newline="\n") as file:
        for obs in _reports(export, decoder, declared, motion, presses, counts):
            write_line(file, obs)
            counts["calls"] += 1
            if obs["event"] is None:
                counts["rejected"] += 1
                reasons[obs["status"]] += 1
            else:
                counts["decoded"] += 1
                kinds[obs["event"]["kind"]] += 1
                emitters[obs["event"]["emitter_kind"]] += 1
    return {"schema_version": 1, "replay_build": decoder.build, "counts": counts, "kinds": kinds,
            "emitters": emitters, "rejection_reasons": reasons, "effects_sha256": sha(out),
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in (
                "extract_movement_effects.py", "movement_effects.py", "movement_evidence.py",
                "extract_input_actions.py", "input_event.py", "inventory_slots.py", "effect_links.py",
                "replication_schema.py", "wire_bits.py", "atomic_io.py")}}


def extract(export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".movement-effects-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    args = parser.parse_args(argv)
    try:
        receipt = extract(args.export_dir, args.out_dir)
    except (OSError, KeyError, ValueError, TypeError, pa.ArrowException) as error:
        print(f"movement effects: {error}", file=sys.stderr)
        return 1
    for name in ("counts", "kinds", "emitters", "rejection_reasons"):
        print(json.dumps(receipt[name], sort_keys=True))
    return int(bool(receipt["counts"]["rejected"]))


if __name__ == "__main__":
    raise SystemExit(main())
