"""Trace Paprika's levitation zones, reported characters and lifted pickups.

Run on a checkpoint export. Keep a separate output directory. windows.ndjson
retains each selected property and any rejection. zones.ndjson links a throw
to a zone, its position list and independent movement samples. pickups.ndjson
tracks each item through a verified proxy attachment, release and possible
landing. A zone time candidate is not a direct actor reference.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from contextlib import closing
import json
import math
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, sha256_file as sha, staged_output, write_line
from effect_links import witness
import extract_gameplay_effects as gas
import levitation as wire
import levitation_force
import levitation_items
from levitation_tracks import Scene, attach_motion
from replication_schema import read_declarations
from wire_bits import (WireError, column_records, iter_selected, load_net_guids, movement_key, read_parquet,
                       require_u32_keys, text_mask)

INPUTS = ("manifest.json", "checkpoint_export_groups.parquet", "checkpoint_export_fields.parquet",
          "actors.parquet", "checkpoint_actors.parquet", "fields.parquet", "checkpoint_fields.parquet",
          "net_guids.parquet", "movement.parquet", "events.parquet")
COUNTS = ("windows", "decoded", "rejected", "managers", "checkpoint_managers", "verified_proxies",
          "zones", "zones_with_cast", "setup_calls", "explicit_stops", "zones_with_stop_flag",
          "zones_without_close", "position_windows",
          "zones_unreported", "zones_unverified", "players", "movement_matches", "movement_within_10",
          "force_applies", "force_removals", "force_deaths_within_50",
          "pickups", "pickups_with_single_zone", "releases", "landings",
          "reciprocal_items", "inventory_transfers",
          "motion_rows", "unbound_motion_rows", "ambiguous_motion_rows")
BUFF = "Default__Buff_Paprika_X_BigLevitate_C"


def _events(export, checkpoint):
    prefix, columns = ("checkpoint_", ["checkpoint_index"]) if checkpoint else ("", [])
    source = read_parquet(export / (prefix + "actors.parquet"),
                          columns=[*columns, "actor_net_guid", "channel_index", "class_path", "event",
                                   "packet_id", "time_ms", "spawn_x", "spawn_y", "spawn_z"])
    for ordinal, row in enumerate(column_records(source)):
        if row["event"] in ("open", "close"):
            row["position"] = [row.pop("spawn_" + axis) for axis in "xyz"]
            row["actor_row_ordinal"] = ordinal
            yield row


def _windows(export, stream, build, declarations, include_pickups):
    checkpoint = stream == "checkpoint_fields"
    columns = [*gas.COLUMNS, "value_i64", "value_str", "value_bool"]
    if checkpoint:
        columns += ["checkpoint_index", "checkpoint_id"]
    groups = pa.array([g for g in wire.MEMBERS if include_pickups or g not in wire.SUPPORT])
    names = pa.array(sorted({n for fields in wire.MEMBERS.values() for n in fields}))

    def mask(batch):
        return pc.and_(text_mask(batch, "group_path", pc.is_in, groups),
                       text_mask(batch, "field_name", pc.is_in, names))

    for ordinal, row in iter_selected(export / (stream + ".parquet"), columns, mask,
                                      probe_columns=["group_path", "field_name"]):
        group, name = row["group_path"], row["field_name"]
        if name not in wire.MEMBERS[group]:
            continue
        if checkpoint and (group, name) not in wire.SNAPSHOT and name != wire.PLAYERS:
            continue
        scope = row.get("checkpoint_index")
        try:
            if checkpoint and scope is None:
                raise WireError("missing_snapshot")
            value = wire.decode(row, build, declarations.get(scope))
            status = "decoded"
        except WireError as error:
            value, status = None, str(error)
        yield {**witness(row, ordinal, value), "population": stream, "checkpoint_index": scope,
               "checkpoint_id": row.get("checkpoint_id"), "status": status}


def add_movement(export, zones, scene, counts):
    """Only one sample of this character on the same tick, before the array."""
    queries = {z["start_ms"] for z in zones if z["players"]}
    if not queries:
        return
    times = pa.array(sorted(queries), pa.uint32())
    columns = ["character_net_guid", "time_ms", "packet_id", "pos_x", "pos_y", "pos_z"]
    samples = defaultdict(list)

    def mask(batch):
        return pc.is_in(movement_key(batch, "time_ms"), times)

    with closing(iter_selected(export / "movement.parquet", columns, mask)) as rows:
        for ordinal, row in rows:
            require_u32_keys(ordinal, row, "movement", "character_net_guid")
            samples[row["character_net_guid"], row["time_ms"]].append((ordinal, row))
    for zone in zones:
        if not zone["players"]:
            continue
        array, = scene.series(zone["zone_net_guid"], wire.PLAYERS)
        for player in zone["players"]:
            player["movement"], player["effects"] = None, None
            rows = samples[player["character_net_guid"], zone["start_ms"]]
            if len(rows) != 1:
                continue
            ordinal, row = rows[0]
            if row["packet_id"] is None:
                continue
            require_u32_keys(ordinal, row, "movement", "packet_id")
            point = [row["pos_" + axis] for axis in "xyz"]
            if (row["packet_id"] >= array["packet_id"]
                    or any(x is None or not math.isfinite(x) for x in point)):
                continue
            distance = math.dist(point, player["player_start"])
            player["movement"] = {"movement_row_ordinal": ordinal, "packet_id": row["packet_id"],
                                  "position": point, "distance": distance}
            counts["movement_matches"] += 1
            counts["movement_within_10"] += distance <= 10


def add_effects(zones, directory):
    """Read the decoded item context. Never attribute an effect by proximity."""
    observed = Counter(dict.fromkeys(("matches", "same_tick_lifts", "players_with_lift"), 0))
    targets, first = {}, {}
    for zone in zones:
        if zone["cast"]:
            cast = zone["cast"]
            for player in zone["players"] or ():
                player["effects"] = []
                key = (zone["zone_net_guid"], cast["ability_net_guid"], cast["caster_net_guid"],
                       player["character_net_guid"])
                targets[key] = (zone["start_ms"], player)
    with (directory / "windows.ndjson").open(encoding="utf-8") as src:
        for line in src:
            row = json.loads(line)
            if row["population"] != "fields" or not row["delta"]:
                continue
            identity = row["identity"]
            for item in row["delta"]["changed_items"]:
                ctx = item["context"]
                key = (ctx["causer_net_guid"], ctx["associated_net_guid"], ctx["source_net_guid"],
                       identity["actor_net_guid"])
                if key not in targets:
                    continue
                start, player = targets[key]
                dt = identity["time_ms"] - start
                same_tick = item["definition_path"] == BUFF and dt == 0
                player["effects"].append({"physical_row_ordinal": row["physical_row_ordinal"],
                                          "component_net_guid": identity["object_net_guid"],
                                          "definition_path": item["definition_path"],
                                          "replication_id": item["replication_id"], "offset_ms": dt,
                                          "same_tick_lift": same_tick, "history": None,
                                          "delete_minus_removal_ms": None})
                if same_tick:
                    ref = (identity["actor_net_guid"], identity["object_net_guid"],
                           item["replication_id"], row["physical_row_ordinal"])
                    first[ref] = (player["effects"][-1], (player["force"] or {}).get("removed_at_ms"))
                observed["matches"] += 1
                observed["same_tick_lifts"] += same_tick
    with (directory / "histories.ndjson").open(encoding="utf-8") as src:
        for line in src:
            data = json.loads(line)
            ref = (data["actor_net_guid"], data["object_net_guid"], data["replication_id"], data["first_row_ordinal"])
            if ref in first:
                effect, removal = first[ref]
                effect["history"] = data
                if removal is not None and data["delete_time_ms"] is not None:
                    effect["delete_minus_removal_ms"] = data["delete_time_ms"] - removal
    observed["players_with_lift"] = sum(any(e["same_tick_lift"] for e in p["effects"])
                                         for _, p in targets.values())
    return observed


def write(export, stage, with_effects):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    declared = read_declarations(export, manifest, set(wire.MEMBERS) | {wire.SIGNATURE} | levitation_force.PATHS)
    counts = Counter(dict.fromkeys(COUNTS, 0))
    reasons = Counter()
    events = [event for cp in (False, True) for event in _events(export, cp)]
    include_pickups = any(e["class_path"] == wire.PROXY and e.get("checkpoint_index") is None for e in events)
    windows = [row for stream in ("fields", "checkpoint_fields")
               for row in _windows(export, stream, build, declared, include_pickups)]
    scene = Scene(events, windows)
    zones = list(scene.zones())
    add_movement(export, zones, scene, counts)
    guids = load_net_guids(export, "path", "outer_net_guid")
    pickups = list(scene.pickups(guids, zones))
    attach_motion(windows, pickups, counts)
    levitation_force.attach(export, zones, scene, guids, declared.get(None), windows, counts)
    levitation_items.attach(export, manifest, pickups, scene, guids, windows, counts)
    windows.sort(key=lambda r: (r["checkpoint_index"] is not None, r["physical_row_ordinal"]))
    effects = None
    if with_effects:
        report = gas.extract(export, stage / "effects")
        reasons.update({"effects_" + k: v for k, v in report["rejection_reasons"].items()})
        effects = add_effects(zones, stage / "effects")

    for row in windows:
        counts["windows"] += 1
        if row["status"] != "decoded":
            counts["rejected"] += 1
            reasons[row["status"]] += 1
        else:
            counts["decoded"] += 1
            if row["field_name"] == wire.POOL:
                counts["checkpoint_managers" if row["checkpoint_index"] is not None else "managers"] += 1
                counts["verified_proxies"] += len(row["proxy_bindings"])
            counts["position_windows"] += row["field_name"] == wire.PLAYERS
            counts["setup_calls"] += row["field_name"] == wire.SET_STOP
            counts["explicit_stops"] += row["field_name"] == wire.EXPLICIT_STOP
    for zone in zones:
        counts["zones"] += 1
        counts["zones_with_cast"] += zone["cast"] is not None
        counts["zones_with_stop_flag"] += (zone["cast"] or {}).get("flag_row_ordinal") is not None
        counts["zones_without_close"] += zone["end_ms"] is None
        counts["zones_unreported"] += zone["position_status"] == "unreported"
        counts["zones_unverified"] += zone["position_status"] == "unverified"
        counts["players"] += len(zone["players"] or ())
    for pickup in pickups:
        counts["pickups"] += 1
        counts["pickups_with_single_zone"] += len(pickup["zone_time_candidates"]) == 1
        counts["releases"] += pickup["release"] is not None
        counts["landings"] += pickup["landing"] is not None

    hashes = {}
    for name, rows in (("windows", windows), ("zones", zones), ("pickups", pickups)):
        dest = stage / f"{name}.ndjson"
        with dest.open("w", encoding="utf-8", newline="\n") as file:
            for record in rows:
                write_line(file, record)
        hashes[name + "_sha256"] = sha(dest)
    return {"schema_version": 1, "replay_build": build, "counts": counts, "effects": effects,
            "rejection_reasons": reasons, **hashes, "source_sha256": {
                name: sha(Path(__file__).with_name(name)) for name in (
                    "extract_levitation.py", "levitation.py", "levitation_tracks.py", "levitation_force.py",
                    "levitation_items.py", "effect_links.py",
                    "check_paprika_movement.py", "replication_schema.py", "wire_bits.py", "inventory_slots.py",
                    "check_checksum_types.py", "validate_type_evidence.py")}}


def extract(export: Path, out: Path, *, with_effects=False):
    inputs = gas.INPUTS + ("movement.parquet", "events.parquet") if with_effects else INPUTS
    return staged_output(export, out, inputs,
                         lambda stage: write(export, stage, with_effects), prefix=".levitation-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--with-effects", action="store_true", help="include directly referenced gameplay effects")
    args = parser.parse_args(argv)
    try:
        result = extract(args.export_dir, args.out_dir, with_effects=args.with_effects)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as error:
        print(f"levitation: {error}", file=sys.stderr)
        return 1
    for key in ("counts", "effects", "rejection_reasons"):
        print(json.dumps(result[key], sort_keys=True))
    return int(bool(result["rejection_reasons"]))


if __name__ == "__main__":
    raise SystemExit(main())
