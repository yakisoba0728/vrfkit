#!/usr/bin/env python3
"""Derive a table of persistent ability effects from an export.

Persistent abilities (smokes, walls, slows, traps, molly/decay zones, recon
bolts, ult orbs) spawn an actor with a class, a spawn location and an
open/close lifetime, all in actors.parquet. This filters the effect actors,
pairs each open with its close into a lifetime, classifies the effect and
writes one row per effect instance.

`spawn_x/y/z` is the spawn transform: a placed effect's world location.
`--tracks` also writes actor_tracks.parquet, one row per `ReplicatedMovement`
update (location, velocity, yaw; world units) or
`MulticastAddSmokeScreenPoint.Translation` wall point. An untyped row stays,
with null coordinates, and is counted by class.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import sys
import tempfile
from collections import Counter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from atomic_io import atomic_write_file, export_inputs, refuse_input_path
from wire_bits import iter_selected, text

# Case-insensitive class-path substrings, broad on purpose. Three false matches
# are handled: Chamber's ult gun ("fire" in "FIreRate", 17,304 rows) by the
# `gun_` leaf exclusion, Breach's ThroughWalls flash by NOT_EFFECT_TOKENS,
# Brimstone's OrbitalStrike by `classify`.
EFFECT_KEYWORDS = (
    "smoke",
    "smokezone",
    "wall",
    "barrier",
    "toxicscreen",
    "slowfield",
    "slow",
    "trap",
    "cage",
    "molotov",
    "fire",
    "decayexplosion",
    "decaynade",
    "orb",
    "drone",
    "scout",
    "recon",
    "nanoswarm",
    "alarmbot",
)

# Removed before matching; Phoenix's `FlameWall_ThroughWall` stays a wall.
NOT_EFFECT_TOKENS = ("throughwall",)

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
    if "smoke" in c or "smokezone" in c:
        return "smoke"
    if "wall" in c or "barrier" in c or "toxicscreen" in c:
        return "wall"
    if "slow" in c:
        return "slow"
    if "trap" in c or "cage" in c:
        return "trap"
    if ("molotov" in c or "fire" in c or "decay" in c or "nanoswarm" in c
            or "orbitalstrike" in c):
        return "damage_zone"
    if "orb" in c:
        return "orb"
    if "drone" in c or "scout" in c or "recon" in c or "alarmbot" in c:
        return "recon"
    return "other"


#: Leaf-name prefix -> `actor_kind`. A projectile and the zone it places are
#: two rows by design (Omen's smoke: a 2.3 s projectile, then a 16 s zone).
ACTOR_KINDS = {"projectile": "projectile", "gameobject": "game_object",
               "zone": "zone", "patch": "patch", "pawn": "pawn"}
#: Every `actor_kind` value, in the order the summary prints them.
ACTOR_KIND_ORDER = ("projectile", "game_object", "zone", "patch", "pawn", "other")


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


def build_with_tally(out_dir: Path) -> tuple[list[dict], dict]:
    actors_path = out_dir / "actors.parquet"
    if not actors_path.exists():
        raise SystemExit(f"no actors.parquet in {out_dir} -- run `vrfkit export` first")

    wanted = ["time_ms", "actor_net_guid", "event", "class_path", "spawn_x", "spawn_y", "spawn_z"]
    with pq.ParquetFile(actors_path, pre_buffer=False) as source:
        table = source.read(columns=wanted, use_threads=False)
    cols = {c: table.column(c).to_pylist() for c in table.column_names}
    guid = cols["actor_net_guid"]
    event = cols["event"]
    time_ms = cols["time_ms"]
    class_path = cols["class_path"]
    sx = cols["spawn_x"]
    sy = cols["spawn_y"]
    sz = cols["spawn_z"]

    # Pair each open with the close after it, never first open to last close.
    events: dict[int, list[tuple]] = {}
    for i in range(len(guid)):
        cp = class_path[i]
        if not is_effect_class(cp):
            continue
        events.setdefault(guid[i], []).append(
            (time_ms[i], event[i], sx[i], sy[i], sz[i], cp)
        )

    # Instances that saw a `dormant` event, once each, however they end.
    tally = {"went_dormant": 0}
    rows: list[dict] = []
    for g, evs in events.items():
        evs.sort(key=lambda e: e[0])
        pending = None  # (open_ms, sx, sy, sz, class_path)
        pending_went_dormant = False
        pending_dormant = False
        for t, ev, x, y, z, cp in evs:
            if ev == "open":
                if pending is None:
                    pending = (t, x, y, z, cp)
                    pending_went_dormant = False
                    pending_dormant = False
                elif pending_dormant:
                    # A wake after dormancy keeps the same instance.
                    pending_dormant = False
                else:
                    # Reopened before closing: keep the earlier instance open-ended.
                    rows.append(_row(g, pending, None))
                    pending = (t, x, y, z, cp)
                    pending_went_dormant = False
                    pending_dormant = False
            elif ev == "close":
                if pending is not None:
                    rows.append(_row(g, pending, t))
                    pending = None
                    pending_went_dormant = False
                    pending_dormant = False
                # A close with no open (opened before the export) is dropped.
            elif ev == "dormant":
                # Dormancy is not destruction: the instance stays open, and
                # the tally tells it from one the export cut off.
                if pending is not None:
                    pending_dormant = True
                    if not pending_went_dormant:
                        pending_went_dormant = True
                        tally["went_dormant"] += 1
        if pending is not None:
            rows.append(_row(g, pending, None))

    rows.sort(key=lambda r: (r["open_ms"], r["actor_net_guid"]))
    return rows, tally


def _row(guid: int, open_rec: tuple, close_ms):
    open_ms, x, y, z, cp = open_rec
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


def _number(value):
    """A JSON number (or absent), else ValueError: a string or list in a
    coordinate slot must not reach a float column as if it were a position."""
    if value is None or (type(value) in (int, float)):
        return value
    raise ValueError(f"coordinate is not a number: {value!r}")


def tracks(export: Path) -> tuple[list[dict], Counter]:
    """`(rows, untyped rows by class)` for actor_tracks.parquet, in wire order."""
    columns = ["time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "value_str"]
    selected = iter_selected(export / "fields.parquet", columns,
                             lambda b: pc.is_in(text(b, "field_name"), value_set=pa.array(TRACK_FIELDS)))
    rows, untyped = [], Counter()
    for _, row in selected:
        out = dict.fromkeys(TRACK_SCHEMA.names)
        out.update(time_ms=row["time_ms"], packet_id=row["packet_id"], actor_net_guid=row["actor_net_guid"],
                   class_name=row["group_path"].rsplit(".", 1)[-1].removesuffix("_ClassNetCache"),
                   source=row["field_name"].split(".", 1)[0])
        value = row["value_str"]
        try:
            if value is None:
                raise ValueError("no value")
            if out["source"] == "ReplicatedMovement":
                movement = json.loads(value)
                location = movement.get("location") or {}
                velocity = movement.get("linear_velocity") or {}
                out.update(x=_number(location.get("x")), y=_number(location.get("y")),
                           z=_number(location.get("z")), vx=_number(velocity.get("x")),
                           vy=_number(velocity.get("y")), vz=_number(velocity.get("z")),
                           yaw=_number((movement.get("rotation") or {}).get("yaw")))
            else:
                x, y, z = (float(part) for part in value.strip("()").split(","))
                out.update(x=x, y=y, z=z)
        except (ValueError, AttributeError):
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
    out.parent.mkdir(parents=True, exist_ok=True)
    track_path.parent.mkdir(parents=True, exist_ok=True)
    with (tempfile.TemporaryDirectory(dir=out.parent) as first,
          tempfile.TemporaryDirectory(dir=track_path.parent) as second):
        staged = Path(first) / "effects"
        staged_tracks = Path(second) / "tracks"
        _write_table(staged, effects)
        _write_table(staged_tracks, movements)
        # Keep a sibling backup outside the temporary directories so even a
        # failed rollback leaves a recoverable copy.
        backup = Path(first).with_suffix(".previous")
        had_output = out.exists()
        if had_output:
            try:
                os.link(out, backup)
            except OSError:
                # FAT and some network volumes do not support hard links.
                with out.open("rb") as source:
                    atomic_write_file(backup, lambda dest: shutil.copyfileobj(source, dest))
        try:
            os.replace(staged, out)
        except BaseException:
            if had_output:
                backup.unlink()
            raise
        try:
            os.replace(staged_tracks, track_path)
        except BaseException:
            if had_output:
                try:
                    os.replace(backup, out)
                except OSError:
                    print(f"FAILED: restore the previous effects file from {backup}", file=sys.stderr)
                    raise
            else:
                out.unlink()
            raise
        if had_output:
            try:
                backup.unlink()
            except OSError as exc:
                print(f"WARNING: previous output remains at {backup}: {exc}", file=sys.stderr)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--export", type=Path, required=True,
                    help="directory written by `vrfkit export` (must hold actors.parquet)")
    ap.add_argument("--out", type=Path, required=True,
                    help="output active_effects.parquet path")
    ap.add_argument("--tracks", type=Path, help="also write actor_tracks.parquet here")
    args = ap.parse_args(argv)
    outputs = [args.out, *([args.tracks] if args.tracks else [])]
    # Reserve even optional export tables while allowing derived files to be regenerated.
    inputs = [*export_inputs(args.export), Path(__file__)]
    try:
        for i, out in enumerate(outputs):
            refuse_input_path(out, inputs + outputs[:i])
            if out.is_symlink() or (out.exists() and not out.is_file()):
                raise ValueError(f"output must be a regular file: {out}")
            target = out.resolve()
            if any(path.resolve() in target.parents for path in inputs + outputs[:i]):
                raise ValueError(f"output lies under a reserved file: {out}")
            if any(target in path.resolve().parents for path in outputs[:i]):
                raise ValueError("one output cannot contain the other")
    except ValueError as exc:
        print(f"FAILED: {exc}", file=sys.stderr)
        return 1

    rows, tally = build_with_tally(args.export)
    cols = {name: [r[name] for r in rows] for name in SCHEMA.names}
    table = pa.Table.from_pydict(cols, schema=SCHEMA)
    if args.tracks:
        track_rows, untyped = tracks(args.export)
        track_table = pa.Table.from_pylist(track_rows, schema=TRACK_SCHEMA)
        _write_pair(args.out, table, args.tracks, track_table)
    else:
        _write_table(args.out, table)

    by_type = Counter(r["effect_type"] for r in rows)
    by_kind = Counter(r["actor_kind"] for r in rows)
    print(f"wrote {args.out} ({len(rows)} effect instances)")
    # Zeros included: a family that stopped matching must read as 0.
    for t in EFFECT_TYPES:
        print(f"  {t:12s} {by_type[t]}")
    print("  by actor kind (class leaf prefix):")
    for k in ACTOR_KIND_ORDER:
        print(f"    {k:12s} {by_kind[k]}")
    open_ended = sum(1 for r in rows if r["close_ms"] is None)
    print(f"  {'open-ended':12s} {open_ended}")
    print(f"  {'':12s} ({tally['went_dormant']} instance(s) went dormant at "
          f"some point, open-ended or not)")
    if args.tracks:
        print(f"wrote {args.tracks} ({len(track_rows)} track rows)")
        for field in TRACK_FIELDS:
            source = field.split(".", 1)[0]
            print(f"  {source}: {sum(r['source'] == source for r in track_rows)}")
        print(f"  untyped rows, kept with null coordinates: {sum(untyped.values())}")
        for name, count in untyped.most_common():
            print(f"    {name}: {count}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
