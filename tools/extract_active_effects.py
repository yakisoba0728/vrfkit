#!/usr/bin/env python3
"""Derive effect actor lifetimes, spawn transforms and optional movement tracks.

An effect family can include several actors per cast, such as a projectile
and the zone it places. Open and close bound replication, not visibility or
damage. A null role and slot mark a name-based candidate or a neutral orb.
`--tracks` adds movement updates and smoke screen points, retaining untyped
updates with null coordinates.
"""

from __future__ import annotations

import argparse
import math
import re
import struct
import sys
from collections import Counter, defaultdict
from contextlib import closing
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from ability_classes import ABILITY_CLASSES, ability_segment
from atomic_io import (atomic_write_file, console, export_inputs, path_exists, refuse_input_path,
                       require_regular_output, run_file_cli, staged_pair, strict_json_loads)
from domain_lifetimes import boundary_rows
from wire_bits import FIELD_LABELS, finite_vector_text, iter_selected, require_selected_keys, text_mask

ULT_ORB = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C"

# Only unfamiliar ability assets use the leaf-name fallback.
EFFECT_KEYWORDS = (
    "smoke", "wall", "barrier", "toxicscreen", "slow", "trap", "cage", "molotov", "fire",
    "decayexplosion", "decaynade", "orb", "drone", "scout", "recon", "nanoswarm", "alarmbot",
    "tripwire", "sonarbolt", "sonarping", "patch_nox_barbedwire", "patch_cable_4_nettoss",
    "patch_nettoss", "revealbolt", "c_explodeypatch", "pandemic_x_circular",
)

# Keep FlameWall in FlameWall_ThroughWall, and ignore the second wire endpoint.
NOT_EFFECT_TOKENS = ("throughwall", "tripwire_secondwire")

EFFECT_TYPES = ("smoke", "wall", "slow", "trap", "damage_zone", "orb", "recon", "other")


def _keyword_text(class_path: str) -> str:
    c = class_path.rsplit("/", 1)[-1].lower()
    for token in NOT_EFFECT_TOKENS:
        c = c.replace(token, "")
    return c


def classify(class_path: str) -> str:
    if known := ABILITY_CLASSES.get(class_path):
        return known.effect_type or "other"
    c = _keyword_text(class_path)
    if "smoke" in c or "pandemic_x_circular" in c:
        return "smoke"
    if "wall" in c or "barrier" in c or "toxicscreen" in c:
        return "wall"
    if "slow" in c or "patch_cable_4_nettoss" in c or "patch_nettoss" in c:
        return "slow"
    if "trap" in c or "cage" in c or "tripwire" in c:
        return "trap"
    if ("molotov" in c or "fire" in c or "decay" in c or "nanoswarm" in c
            or "orbitalstrike" in c or "c_explodeypatch" in c or "patch_nox_barbedwire" in c):
        return "damage_zone"
    if "orb" in c:
        return "orb"
    if any(k in c for k in ("drone", "scout", "recon", "alarmbot", "sonarbolt", "sonarping", "revealbolt")):
        return "recon"
    return "other"


ACTOR_KINDS = {"projectile": "projectile", "gameobject": "game_object",
               "zone": "zone", "patch": "patch", "pawn": "pawn"}
ACTOR_KIND_ORDER = (*ACTOR_KINDS.values(), "other")


def actor_kind(class_path: str) -> str:
    """The leaf's first `_`-separated token as a kind; `other` if unlisted."""
    leaf = class_path.rsplit("/", 1)[-1].split(".", 1)[0]
    return ACTOR_KINDS.get(leaf.split("_", 1)[0].lower(), "other")


AGENT_RE = re.compile(r"/Game/Characters/(\w+)/")


def agent_codename(class_path: str) -> str:
    m = AGENT_RE.search(class_path)
    return m.group(1) if m else ""


def is_effect_class(class_path: str) -> bool:
    if not class_path:
        return False
    if known := ABILITY_CLASSES.get(class_path):
        return known.effect_type is not None
    if class_path == ULT_ORB:
        return True
    if not ability_segment(class_path):
        return False
    c = _keyword_text(class_path)
    return not c.startswith(("ability_", "gun_")) and any(k in c for k in EFFECT_KEYWORDS)


SKIPPED_PREFIXES = ("GameObject_", "Patch_", "Projectile_", "Zone_")


def _read_events(actors_path: Path, tally: dict) -> dict:
    """Keep all boundaries of each effect GUID, including a classless close."""
    events, selected, skipped, endpoints = defaultdict(list), set(), defaultdict(set), set()
    for guid, event, time, path, _, *coords in boundary_rows(actors_path, "spawn_x", "spawn_y", "spawn_z"):
        events[guid].append((time, event, path, coords))
        if is_effect_class(path):
            selected.add(guid)
            continue
        leaf = path.rsplit("/", 1)[-1].rsplit(".", 1)[-1] if path else ""
        if "tripwire_secondwire" in leaf.lower():
            endpoints.add(guid)
        elif path not in ABILITY_CLASSES and leaf.startswith(SKIPPED_PREFIXES):
            skipped[leaf].add(guid)
    tally["skipped"] = {leaf: len(guids) for leaf, guids in skipped.items()}
    tally["companion_ends"] = len(endpoints)
    return {guid: events[guid] for guid in selected}


def _instances(guid: int, events: list, tally: dict):
    """Pair one actor's boundaries, carrying its first transform across a wake."""
    pending, counted = None, False
    for t, event, path, coords in events:
        if event == "open":
            if pending is not None:
                yield _row(guid, pending, None)
            pending = (t, *coords, path) if is_effect_class(path) else None
            counted = False
        elif pending is None:
            if event == "close" and is_effect_class(path):
                tally["closes_without_open"] += 1
        elif event == "close":
            yield _row(guid, pending, t)
            pending = None
        elif not counted:
            tally["went_dormant"] += 1
            counted = True
    if pending is not None:
        yield _row(guid, pending, None)


def build_with_tally(out_dir: Path) -> tuple[list[dict], dict]:
    actors_path = out_dir / "actors.parquet"
    if not path_exists(actors_path):
        raise SystemExit(f"no actors.parquet in {out_dir} -- run `vrfkit export` first")
    tally = {"went_dormant": 0, "closes_without_open": 0}
    rows = [row for guid, events in _read_events(actors_path, tally).items()
            for row in _instances(guid, events, tally)]
    rows.sort(key=lambda r: (r["open_ms"], r["actor_net_guid"]))
    tally["keyword_candidates"] = sum(r["actor_category"] is None and r["class_path"] != ULT_ORB
                                      for r in rows)
    return rows, tally


MAX_FLOAT32 = float.fromhex("0x1.fffffep+127")
SPAWN = struct.Struct("<3f")


def _row(guid: int, open_rec: tuple, close_ms):
    open_ms, x, y, z, cp = open_rec
    known = ABILITY_CLASSES.get(cp)
    point = (x, y, z)
    if point != (None, None, None) and (
            not all(type(v) in (int, float) and abs(v) <= MAX_FLOAT32 for v in point)
            or SPAWN.unpack(SPAWN.pack(*point)) != point):
        raise ValueError("expected three finite float32 spawn coordinates")
    return {
        "actor_net_guid": guid, "class_path": cp, "effect_type": classify(cp),
        "actor_kind": actor_kind(cp), "agent": agent_codename(cp),
        "ability_slot": known.ability_slot if known else None,
        "ability_name": known.ability_name if known else None,
        "actor_category": known.actor_category if known else None,
        "spawn_x": x, "spawn_y": y, "spawn_z": z, "open_ms": open_ms, "close_ms": close_ms,
        "duration_ms": (close_ms - open_ms) if close_ms is not None else None,
    }


TRACK_FIELDS = ("ReplicatedMovement", "MulticastAddSmokeScreenPoint.Translation")
TRACK_AXES = ("x", "y", "z", "vx", "vy", "vz", "yaw")
TRACK_SCHEMA = pa.schema([
    ("time_ms", pa.int64()), ("packet_id", pa.int64()), ("actor_net_guid", pa.int64()),
    ("class_name", pa.string()), ("source", pa.string()),
    *((axis, pa.float64()) for axis in TRACK_AXES),
])


def _component(movement, key, axes=("x", "y", "z")):
    value = movement.get(key)
    if value is None:
        return {}
    result = {}
    for axis in axes:
        number = value.get(axis)
        if type(number) not in (int, float) or not math.isfinite(number) or float(number) != number:
            raise ValueError("expected a complete finite movement component")
        result[axis] = float(number)
    return result


def tracks(export: Path) -> tuple[list[dict], Counter]:
    """`(rows, untyped rows by class)` for actor_tracks.parquet, in wire order."""
    columns = ["time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "value_str"]
    names = pa.array(TRACK_FIELDS)
    empty_track = dict.fromkeys(TRACK_SCHEMA.names)

    def mask(batch):
        keep = text_mask(batch, "field_name", pc.is_in, names)
        require_selected_keys(batch, keep, columns[:3])
        return keep

    selected = iter_selected(export / "fields.parquet", columns, mask, require_columns=True,
                             text_columns=FIELD_LABELS, presence=("foreign", ("value_bool", "value_f64", "value_i64", "object_net_guid")))
    rows, untyped = [], Counter()
    with closing(selected):
        for _, row in selected:
            if not isinstance(row["group_path"], str):
                raise ValueError("track has no group_path")
            out = empty_track.copy()
            out.update(time_ms=row["time_ms"], packet_id=row["packet_id"], actor_net_guid=row["actor_net_guid"],
                       class_name=row["group_path"].rsplit(".", 1)[-1].removesuffix("_ClassNetCache"),
                       source=row["field_name"].split(".", 1)[0])
            value = row["value_str"]
            try:
                if row["foreign"] or not isinstance(value, str):
                    raise ValueError("no text value")
                if out["source"] == "ReplicatedMovement":
                    movement = strict_json_loads(value, preserve_negative_zero=True)
                    location = _component(movement, "location")
                    velocity = _component(movement, "linear_velocity")
                    rotation = _component(movement, "rotation", ("pitch", "yaw", "roll"))
                    out.update(x=location.get("x"), y=location.get("y"), z=location.get("z"),
                               vx=velocity.get("x"), vy=velocity.get("y"), vz=velocity.get("z"),
                               yaw=rotation.get("yaw"))
                else:
                    point = finite_vector_text(value)
                    if point is None:
                        raise ValueError("invalid track position")
                    out["x"], out["y"], out["z"] = point
            except (ValueError, AttributeError, OverflowError):
                # No value, or text that is not the vector it should be: a row
                # with null coordinates and a count, never a plausible position.
                untyped[out["class_name"]] += 1
                out.update(dict.fromkeys(TRACK_AXES))
            rows.append(out)
    return rows, untyped


SCHEMA = pa.schema([
    ("actor_net_guid", pa.int64()),
    *((name, pa.string()) for name in ("class_path", "effect_type", "actor_kind", "agent")),
    *((name, pa.float32()) for name in ("spawn_x", "spawn_y", "spawn_z")),
    *((name, pa.int64()) for name in ("open_ms", "close_ms", "duration_ms")),
    ("ability_slot", pa.string()), ("actor_category", pa.string()), ("ability_name", pa.string()),
])


def _write_table(target: Path, table: pa.Table) -> None:
    atomic_write_file(target, lambda out: pq.write_table(table, out, compression="zstd"))


def _write_pair(out: Path, effects: pa.Table, track_path: Path, movements: pa.Table) -> None:
    """Finish both files before publication, even across different volumes."""
    with staged_pair(out, track_path, label="effects") as (staged, staged_tracks):
        _write_table(staged, effects)
        _write_table(staged_tracks, movements)


def _outputs(args):
    """Reserve even optional export tables while allowing derived files to be regenerated."""
    inputs = [*export_inputs(args.export), Path(__file__)]
    targets = []
    for out in (args.out, args.tracks):
        if out is None:
            continue
        target = require_regular_output(out)
        refuse_input_path(target, inputs + targets)
        if any(target in path.parents for path in targets):
            raise ValueError("one output cannot contain the other")
        targets.append(target)
    return targets


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--export", type=Path, required=True,
                    help="directory written by `vrfkit export` (must hold actors.parquet)")
    ap.add_argument("--out", type=Path, required=True,
                    help="output active_effects.parquet path")
    ap.add_argument("--tracks", type=Path, help="also write actor_tracks.parquet here")
    args = ap.parse_args(argv)
    try:
        _outputs(args)
        rows, tally = build_with_tally(args.export)
        table = pa.Table.from_pylist(rows, schema=SCHEMA)
        if args.tracks:
            track_rows, untyped = tracks(args.export)
            track_table = pa.Table.from_pylist(track_rows, schema=TRACK_SCHEMA)
        # A link or its parent may have changed during the scan. Publish to
        # the entries verified here, even for a single table.
        outputs = _outputs(args)
    except (OSError, ValueError, KeyError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 1

    if args.tracks:
        _write_pair(outputs[0], table, outputs[1], track_table)
    else:
        _write_table(outputs[0], table)

    by_type = Counter(r["effect_type"] for r in rows)
    by_kind = Counter(r["actor_kind"] for r in rows)
    console(f"wrote {args.out} ({len(rows)} effect instances)")
    for t in EFFECT_TYPES:
        print(f"  {t:12s} {by_type[t]}")
    print("  by actor kind (class leaf prefix):")
    for k in ACTOR_KIND_ORDER:
        console(f"    {k:12s} {by_kind[k]}")
    open_ended = sum(1 for r in rows if r["close_ms"] is None)
    print(f"  {'open-ended':12s} {open_ended}")
    print(f"  {'':12s} ({tally['went_dormant']} instance(s) went dormant at "
          f"some point, open-ended or not)")
    print(f"  closes without an open, dropped: {tally['closes_without_open']}")
    print(f"  keyword-only candidates: {tally['keyword_candidates']}")
    skipped = tally["skipped"]
    print(f"  unmapped effect candidate classes: {len(skipped)}")
    print(f"  companion tripwire ends: {tally['companion_ends']}")
    for prefix in SKIPPED_PREFIXES:
        print(f"  {prefix} actors left out: {sum(n for leaf, n in skipped.items() if leaf.startswith(prefix))}")
    for leaf, count in sorted(skipped.items(), key=lambda kv: (-kv[1], kv[0])):
        console(f"    {leaf}: {count}")
    if args.tracks:
        console(f"wrote {args.tracks} ({len(track_rows)} track rows)")
        for field in TRACK_FIELDS:
            source = field.split(".", 1)[0]
            print(f"  {source}: {sum(r['source'] == source for r in track_rows)}")
        print(f"  untyped rows, kept with null coordinates: {sum(untyped.values())}")
        for name, count in untyped.most_common():
            console(f"    {name}: {count}")
    return 0


if __name__ == "__main__":
    raise SystemExit(run_file_cli(main))
