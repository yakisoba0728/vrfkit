#!/usr/bin/env python3
"""Derive a table of persistent ability effects from an export.

Persistent abilities (smokes, walls, slows, traps and trapwires, molly, decay
and explosive patches, recon and reveal bolts, ult orbs) spawn an actor with a class, a spawn location and an
open/close lifetime, all in actors.parquet. This filters the effect actors,
pairs each open with its close into a lifetime, classifies the effect and
writes one row per effect instance. A `close` with no open before it, and every
unmapped game object, patch, projectile or zone class, are counted and
printed. A trapwire's second endpoint is counted separately. A sonar pulse
and the bolt that emitted it are different actors.

`spawn_x/y/z` is the spawn transform: a placed effect's world location.
`--tracks` also writes actor_tracks.parquet, one row per `ReplicatedMovement`
update (location, velocity, yaw; world units) or
`MulticastAddSmokeScreenPoint.Translation` wall point. An untyped row stays,
with null coordinates, and is counted by class.
"""

from __future__ import annotations

import argparse
import re
import sys
from collections import Counter, defaultdict
from contextlib import closing
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import (atomic_write_file, console, export_inputs, path_exists, refuse_input_path,
                       require_regular_output, run_file_cli, staged_pair, strict_json_loads)
from domain_lifetimes import Dormancy, boundary_rows
from wire_bits import finite_vector_text, iter_selected, require_selected_keys, require_text_columns, text_mask

# Case-insensitive class-path substrings, broad on purpose. Three false matches
# are handled: Chamber's ult gun ("fire" in "FIreRate", 17,304 rows) by the
# `gun_` leaf exclusion, Breach's ThroughWalls flash by NOT_EFFECT_TOKENS,
# Brimstone's OrbitalStrike by `classify`.
EFFECT_KEYWORDS = (
    "smoke", "wall", "barrier", "toxicscreen", "slow", "trap", "cage", "molotov", "fire",
    "decayexplosion", "decaynade", "orb", "drone", "scout", "recon", "nanoswarm", "alarmbot",
    "tripwire", "sonarbolt", "sonarping", "patch_nox_barbedwire", "patch_cable_4_nettoss",
    "patch_nettoss", "revealbolt", "c_explodeypatch", "pandemic_x_circular",
)

# Removed before matching. Phoenix's `FlameWall_ThroughWall` stays a wall; a
# `TripWire_SecondWire` is the other end of a trapwire already counted.
NOT_EFFECT_TOKENS = ("throughwall", "tripwire_secondwire")

#: Every `effect_type` value, in the order the summary prints them.
EFFECT_TYPES = ("smoke", "wall", "slow", "trap", "damage_zone", "orb", "recon", "other")


def _keyword_text(class_path: str) -> str:
    """The lower-cased class path with `NOT_EFFECT_TOKENS` removed."""
    c = class_path.lower()
    for token in NOT_EFFECT_TOKENS:
        c = c.replace(token, "")
    return c


# A class's coarse effect family. Order matters: "SlowField" is a slow, and
# "OrbitalStrike" a damage zone before "orb" can claim it.
def classify(class_path: str) -> str:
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


#: Leaf-name prefix -> `actor_kind`. A projectile and the zone it places are
#: two rows by design (Omen's smoke: a 2.3 s projectile, then a 16 s zone).
ACTOR_KINDS = {"projectile": "projectile", "gameobject": "game_object",
               "zone": "zone", "patch": "patch", "pawn": "pawn"}
#: Every `actor_kind` value, in the order the summary prints them.
ACTOR_KIND_ORDER = (*ACTOR_KINDS.values(), "other")


def actor_kind(class_path: str) -> str:
    """The leaf's first `_`-separated token as a kind; `other` if unlisted."""
    leaf = class_path.rsplit("/", 1)[-1].split(".", 1)[0]
    return ACTOR_KINDS.get(leaf.split("_", 1)[0].lower(), "other")


# The internal agent codename from /Game/Characters/<name>/ (Sarge = Brimstone,
# Smonk = Clove, Pandemic = Viper, ...), left as-is: display names are
# equippable_table.py's.
AGENT_RE = re.compile(r"/Game/Characters/(\w+)/")


def agent_codename(class_path: str) -> str:
    m = AGENT_RE.search(class_path)
    return m.group(1) if m else ""


def is_effect_class(class_path: str) -> bool:
    if not class_path:
        return False
    c = _keyword_text(class_path)
    if not any(k in c for k in EFFECT_KEYWORDS):
        return False
    # `Ability_` leaves are controllers alive all match, not the actor they
    # spawn; `Gun_` leaves are weapons.
    leaf = class_path.rsplit("/", 1)[-1].lower()
    if leaf.startswith(("ability_", "gun_")):
        return False
    return True


#: Leaf prefixes an effect could hide behind: what the filter leaves out is tallied.
SKIPPED_PREFIXES = ("GameObject_", "Patch_", "Projectile_", "Zone_")


def _read_events(actors_path: Path, tally: dict) -> dict:
    """Keep all boundaries of each effect GUID, including a classless close."""
    events, selected, skipped, endpoints = defaultdict(list), set(), defaultdict(set), set()
    for guid, event, time, path, packet, channel, *coords in boundary_rows(
            actors_path, "spawn_x", "spawn_y", "spawn_z", channel=True):
        events[guid].append((time, -1 if packet is None else packet, channel, event, path, coords))
        if is_effect_class(path):
            selected.add(guid)
            continue
        leaf = path.rsplit("/", 1)[-1].rsplit(".", 1)[-1] if path else ""
        if "tripwire_secondwire" in leaf.lower():
            endpoints.add(guid)
        elif leaf.startswith(SKIPPED_PREFIXES):
            skipped[leaf].add(guid)
    tally["skipped"] = {leaf: len(guids) for leaf, guids in skipped.items()}
    tally["companion_ends"] = len(endpoints)
    return {guid: events[guid] for guid in selected}


def _instances(guid: int, events: list, tally: dict):
    """Pair one actor's boundaries, carrying its first transform across a wake."""
    dormancy, pending, opened_on, counted = Dormancy(), None, None, False
    for t, _, channel, event, path, coords in sorted(events, key=lambda entry: entry[:2]):
        wake = dormancy.continues(guid, event)
        if event == "open" and not wake:
            if pending is not None:
                yield _row(guid, pending, None)
            pending = (t, *coords, path) if is_effect_class(path) else None
            opened_on, counted = channel, False
        elif pending is None:
            if event == "close" and is_effect_class(path):
                tally["closes_without_open"] += 1
        elif (path and path != pending[-1]) or (not wake and channel != opened_on):
            raise ValueError("inconsistent effect class or channel")
        elif wake:
            opened_on = channel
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
    # `went_dormant` counts each instance that saw a `dormant` event once, however it ends.
    tally = {"went_dormant": 0, "closes_without_open": 0}
    rows = [row for guid, events in _read_events(actors_path, tally).items()
            for row in _instances(guid, events, tally)]
    rows.sort(key=lambda r: (r["open_ms"], r["actor_net_guid"]))
    return rows, tally


MAX_FLOAT32 = float.fromhex("0x1.fffffep+127")


def _row(guid: int, open_rec: tuple, close_ms):
    open_ms, x, y, z, cp = open_rec
    if (x, y, z) != (None, None, None) and not all(
            type(v) in (int, float) and abs(v) <= MAX_FLOAT32 for v in (x, y, z)):
        raise ValueError("expected three finite float32 spawn coordinates")
    return {
        "actor_net_guid": guid,
        "class_path": cp,
        "effect_type": classify(cp),
        "actor_kind": actor_kind(cp),
        "agent": agent_codename(cp),
        "spawn_x": x,
        "spawn_y": y,
        "spawn_z": z,
        "open_ms": open_ms,
        "close_ms": close_ms,
        "duration_ms": (close_ms - open_ms) if close_ms is not None else None,
    }


TRACK_FIELDS = ("ReplicatedMovement", "MulticastAddSmokeScreenPoint.Translation")
TRACK_SCHEMA = pa.schema([
    pa.field("time_ms", pa.int64()), pa.field("packet_id", pa.int64()),
    pa.field("actor_net_guid", pa.int64()), pa.field("class_name", pa.string()),
    pa.field("source", pa.string()),
    *(pa.field(axis, pa.float64()) for axis in ("x", "y", "z", "vx", "vy", "vz", "yaw")),
])


def _component(movement, key, axes=("x", "y", "z")):
    value = movement.get(key)
    if value is None:
        return {}
    if not isinstance(value, dict) or not all(
            type(value.get(k)) in (int, float) and abs(value[k]) <= sys.float_info.max for k in axes):
        raise ValueError("expected a complete finite movement component")
    return value


def tracks(export: Path) -> tuple[list[dict], Counter]:
    """`(rows, untyped rows by class)` for actor_tracks.parquet, in wire order."""
    columns = ["time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "value_str"]
    names = pa.array(TRACK_FIELDS)
    empty_track = dict.fromkeys(TRACK_SCHEMA.names)

    def mask(batch):
        require_text_columns(batch.schema, "field_name")
        keep = text_mask(batch, "field_name", pc.is_in, names)
        require_selected_keys(batch, keep, columns[:3])
        return keep

    selected = iter_selected(export / "fields.parquet", columns, mask, require_columns=True,
                             presence=("foreign", ("value_bool", "value_f64", "value_i64", "object_net_guid")))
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
                    movement = strict_json_loads(value)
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
                for axis in ("x", "y", "z", "vx", "vy", "vz", "yaw"):
                    out[axis] = None
            rows.append(out)
    return rows, untyped


SCHEMA = pa.schema([
    pa.field("actor_net_guid", pa.int64()),
    pa.field("class_path", pa.string()),
    pa.field("effect_type", pa.string()),
    pa.field("actor_kind", pa.string()),
    pa.field("agent", pa.string()),
    pa.field("spawn_x", pa.float32()),
    pa.field("spawn_y", pa.float32()),
    pa.field("spawn_z", pa.float32()),
    pa.field("open_ms", pa.int64()),
    pa.field("close_ms", pa.int64()),
    pa.field("duration_ms", pa.int64()),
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
        protected = inputs + targets
        refuse_input_path(target, protected)
        if any(path.resolve() in target.parents for path in protected):
            raise ValueError(f"output lies under a reserved file: {out}")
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
    # Zeros included: a family that stopped matching must read as 0.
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
