"""Measure each class's `ReplicatedMovement` location level against its spawn.

usage: python tools/check_rep_movement_levels.py EXPORT_OR_PARENT [...]

The wire packs `round(world * scale)` and says only "scaled", so a wrong level
decodes with no error (docs/DATA.md#replicatedmovementlocation-is-world-units-at-a-per-class-level).
Per class, the main `fields.parquet` rows are read from `raw_bits` by
validate_type_evidence's reader:

- join: an `actors.parquet` `open` row with |spawn| >= 50 and the first row of
  the same actor, class, channel and `time_ms` (and packet when available); ratio = |packed| / |spawn| on scaled
  rows. The level is the scale (1, 10, 100) nearest the median ratio; it is
  clean when every join reads within rounding (0.5 / scale + 0.06) of the spawn.
- speed: consecutive rows of one actor, 0 < dt <= 0.2 s, |velocity| >= 200:
  median of (|step| / dt) / |velocity| at the measured level.
- rotator: rows consumed exactly as byte only / short only / either / neither.
  A stationary class must also pass its stricter presence-bit and zero-velocity
  checks. Two successful reads alone do not rule out conflicting angles.

A class the overlay types (`table.rs`, `scoped_types.rs`) must measure clean
at its declared level, with no row only the other rotator width consumes and
a typed value (`value_str`) on every row. `--require-all` also fails on
missing classes and on typed classes with no usable spawn join. The three
Paprika classes use world-space evidence from check_paprika_movement.py
when they have no join. Exit 1 on a failed check and 2 when there is no
export or no `ReplicatedMovement` row.
"""
from __future__ import annotations

import argparse
import math
import re
import statistics
import sys
from array import array
from collections import Counter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import console, load_manifest
from check_paprika_movement import CLASSES as PAPRIKA_CLASSES
from export_scan import discover_exports
from overlay_mirror import overlay_entries, scoped_entries
from validate_type_evidence import decode_exact
from wire_bits import (VALUE_COLUMNS, finite_measurements, iter_selected, iter_text_matches,
                       require_selected_keys, require_u32_keys, text_mask)

FIELD = "ReplicatedMovement"
SRC = Path(__file__).resolve().parents[1] / "crates" / "vrf-decode" / "src"
LEVELS = {1: "RoundWholeNumber", 10: "RoundOneDecimal", 100: "RoundTwoDecimals"}
WIDTHS = {"ByteComponents": "RepMovementByte", "ShortComponents": "RepMovementShort"}
MIN_SPAWN, MIN_SPEED, MAX_DT = 50.0, 200.0, 0.2
#: The spawn itself is sent to a tenth of a unit, plus f32 slack.
SPAWN_SLACK = 0.06
KEYS = ("time_ms", "channel_index", "actor_net_guid")
SPAWN = ("spawn_x", "spawn_y", "spawn_z")
FIELD_COLUMNS = [*KEYS, "group_path", "compatible_checksum", "bit_count", "raw_bits", "value_str",
                 "field_name", "packet_id", "handle"]


def declared_types(src: Path = SRC) -> dict[str, tuple[str, str] | str]:
    """group -> (rotator, level) for a RepMovement entry, else the type text."""
    table = overlay_entries((src / "table.rs").read_text(encoding="utf-8"))
    scoped = scoped_entries((src / "scoped_types.rs").read_text(encoding="utf-8"))
    declared = {}
    for group, field_type in [(g, t) for g, n, t in table if n == FIELD] + [
            (g, t) for n, g, _c, t in scoped if n == FIELD]:
        m = re.search(r"RotatorQuantization::(\w+), location: VectorQuantization::(\w+)",
                      field_type)
        stationary = re.search(r"StationaryRepMovement \{ location: VectorQuantization::(\w+) \}", field_type)
        if stationary:
            declared[group] = ("Stationary", stationary.group(1))
        else:
            declared[group] = m.group(1, 2) if m else field_type.removeprefix("FieldType::")
    return declared


class ClassStats:
    def __init__(self):
        self.rows = self.typed = 0
        self.stationary = 0
        self.rotator = Counter()
        self.checksums, self.builds, self.join_builds = Counter(), set(), set()
        # The level is only known after the last join. Retain the scalar
        # ratios and reduce worst-axis error for each candidate online.
        self.joins = array("d")
        self.worst = dict.fromkeys(LEVELS, 0.0)
        self.unscaled = 0
        # Keep the operands separate so (step / dt) / scale / speed keeps
        # the original floating-point rounding order.
        self.steps = array("d")
        self.speeds = array("d")


def decode(raw: bytes | None, bits: int):
    """(location, velocity, width) or None; width is "either" when both
    rotator widths consume the payload exactly."""
    results = {}
    for name in WIDTHS.values():
        try:
            results[name] = decode_exact(raw, bits, name)
        except ValueError:
            pass
    if not results:
        return None
    width = "either" if len(results) == 2 else next(iter(results))
    value = next(iter(results.values()))
    return value["location"], value["linear_velocity"], width


def _spawns(export):
    spawns = {}
    actors = iter_text_matches(export / "actors.parquet", [*KEYS, "class_path", *SPAWN],
                               event="open", optional=("packet_id",))
    for ordinal, row in actors:
        xyz = tuple(row[k] for k in SPAWN)
        if not finite_measurements(xyz) or math.hypot(*xyz) < MIN_SPAWN:
            continue
        require_u32_keys(ordinal, row, "actors", *KEYS)
        if "packet_id" in row:
            require_u32_keys(ordinal, row, "actors", "packet_id")
        key = tuple(row[k] for k in KEYS)
        if key in spawns:
            raise ValueError("duplicate spawn witness")
        spawns[key] = row["class_path"], row.get("packet_id"), xyz
    return spawns


def _movement(batch):
    selected = text_mask(batch, "field_name", pc.equal, FIELD)
    require_selected_keys(batch, selected, (*KEYS, "compatible_checksum"), ("packet_id", "handle"))
    return selected


def read_export(export: Path, stats: dict[str, ClassStats], unjoined: Counter, stationary: set[str]) -> int:
    build = load_manifest(export).get("replay_build", "?")
    if not isinstance(build, str):
        raise ValueError("invalid replay_build")
    spawns = _spawns(export)
    rows, last = 0, {}
    movement = iter_selected(export / "fields.parquet", FIELD_COLUMNS, _movement, as_tuple=True,
                             require_columns=True, text_columns=("group_path", "field_name", "value_str"),
                             presence=("rival", (*VALUE_COLUMNS[:-1], "object_net_guid")))
    for _, (t, c, g, group, checksum, bits, raw, text, _field, packet, _handle, rival) in movement:
        if not group or rival or text == "":
            raise ValueError("invalid movement group or typed projection")
        # A damaged first payload still consumes the slot for that spawn.
        cls, opened, spawn = spawns.pop((t, c, g), (None, None, None))
        if spawn is not None and (cls != group or opened is not None and opened != packet):
            raise ValueError("movement does not match the spawn class and packet")
        rows += 1
        s = stats.get(group)
        if s is None:
            stats[group] = s = ClassStats()
        s.rows += 1
        s.typed += text is not None
        s.checksums[checksum] += 1
        s.builds.add(build)
        decoded = decode(raw, bits)
        s.rotator[decoded[2] if decoded else "neither"] += 1
        if group in stationary:
            try:
                decode_exact(raw, bits, "RepMovementStationary")
            except ValueError:
                pass  # verdict requires a successful read for every row
            else:
                s.stationary += 1
        if decoded is None:
            last.pop((c, g), None)
            if spawn is not None:
                unjoined[cls] += 1
            continue
        location, velocity, _width = decoded
        packed = location.get("packed") if location.get("scaled") else None
        if spawn is not None:
            if packed is None:
                s.unscaled += 1
            else:
                s.joins.append(math.hypot(*packed) / math.hypot(*spawn))
                for level in LEVELS:
                    error = max(abs(p / level - q) for p, q in zip(packed, spawn))
                    s.worst[level] = max(s.worst[level], error)
                s.join_builds.add(build)
        previous = last.get((c, g))
        if previous and previous[3] == group and packed is not None and previous[1] is not None:
            dt, speed = (t - previous[0]) / 1000, math.hypot(*previous[2])
            if 0 < dt <= MAX_DT and speed >= MIN_SPEED:
                step = math.dist(packed, previous[1])
                s.steps.append(step / dt)
                s.speeds.append(speed)
        last[(c, g)] = (t, packed, velocity, group)
    unjoined.update(cls for cls, _, _ in spawns.values())
    return rows


def percentile(ordered: list[float], q: float) -> float:
    return ordered[min(len(ordered) - 1, int(q * len(ordered)))]


def measure(s: ClassStats) -> dict:
    """The level, its ratio percentiles and worst join, speed and rotator width."""
    out = {"level": None, "clean": False, "ratio": None, "worst": None, "speed": None}
    ratios = sorted(s.joins)
    if ratios:
        median = statistics.median(ratios)
        scale = min(LEVELS, key=lambda k: abs(math.log(max(median, 1e-9) / k)))
        worst = s.worst[scale]
        out.update(level=LEVELS[scale], worst=worst,
                   clean=worst <= 0.5 / scale + SPAWN_SLACK,
                   ratio=tuple(percentile(ratios, q) for q in (0.01, 0.5, 0.99)))
        if s.steps:
            out["speed"] = statistics.median(v / scale / speed
                                             for v, speed in zip(s.steps, s.speeds, strict=True))
    rotator = s.rotator
    only = [name for name in WIDTHS.values() if rotator[name]]
    out["width"] = (only[0] if len(only) == 1 and not rotator["neither"]
                    else "either" if not only and not rotator["neither"] else None)
    return out


def verdict(declared, m: dict, s: ClassStats) -> tuple[str, bool]:
    """(text, fails)."""
    if not isinstance(declared, tuple):
        state = "untyped" if declared is None else f"declared {declared}"
        if m["level"] is None:
            return f"{state}, no joins", False
        level = m["level"] if m["clean"] else "not clean"
        return f"{state}, {level}, rotator {m['width'] or 'inconsistent'}", False
    rotator, level = declared
    if rotator == "Stationary":
        if s.stationary != s.rows or s.rotator["either"] != s.rows:
            return "FAILED: not every row matches the stationary layout", True
    elif s.rotator[WIDTHS[rotator]] + s.rotator["either"] != s.rows:
        return f"FAILED: {rotator} does not consume every row", True
    if s.typed < s.rows:
        return f"FAILED: {s.rows - s.typed} of {s.rows} rows have no typed value", True
    if m["level"] is None:
        return "typed, no joins", False
    if not m["clean"]:
        return f"FAILED: declared {level}, measured not clean", True
    if m["level"] != level:
        return f"FAILED: declared {level}, measured {m['level']}", True
    return "typed, agrees", False


def fmt(value, spec: str) -> str:
    return "?" if value is None else format(value, spec)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("roots", nargs="+", type=Path)
    parser.add_argument("--require-all", action="store_true",
                        help="require every typed class and a usable spawn join except for Paprika")
    args = parser.parse_args(argv)
    try:
        exports = discover_exports(args.roots)
        declared = declared_types()
        stationary = {g for g, t in declared.items() if isinstance(t, tuple) and t[0] == "Stationary"}
        stats: dict[str, ClassStats] = {}
        unjoined = Counter()
        rows = sum(read_export(export, stats, unjoined, stationary) for export in exports)
    except (KeyError, OSError, TypeError, ValueError, pa.ArrowException) as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 2
    builds = set().union(*(s.builds for s in stats.values())) if stats else set()
    print(f"exports {len(exports)}, builds {len(builds)}, {FIELD} rows {rows:,}, "
          f"classes {len(stats)}")
    if not rows:
        print(f"FAILED: no {FIELD} row", file=sys.stderr)
        return 2
    print("class | rows | typed | joins (builds) | opens unjoined | unscaled | ratio p1/p50/p99 | "
          "worst | speed (pairs) | rotator byte/short/either/neither | checksums | verdict | group")
    failed = 0
    for group in sorted(stats):
        s, m = stats[group], measure(stats[group])
        text, fails = verdict(declared.get(group), m, s)
        failed += fails
        ratio = "/".join(fmt(r, ".4f") for r in m["ratio"]) if m["ratio"] else "?"
        rot = "/".join(str(s.rotator[k]) for k in (*WIDTHS.values(), "either", "neither"))
        sums = ",".join(f"{c}" for c, _n in s.checksums.most_common())
        console(f"{group.rsplit('.', 1)[-1]} | {s.rows} | {s.typed} | {len(s.joins)} "
                f"({len(s.join_builds)}) | {unjoined[group]} | {s.unscaled} | {ratio} | "
                f"{fmt(m['worst'], '.4f')} | {fmt(m['speed'], '.2f')} ({len(s.steps)}) | {rot} | "
                f"{sums} | {text} | {group}")
    typed = {group for group, d in declared.items() if isinstance(d, tuple)}
    missing = typed - stats.keys()
    no_join = {group for group in typed & stats.keys() if not stats[group].joins}
    independent = no_join.intersection(PAPRIKA_CLASSES)
    print(f"typed classes with no row: {len(missing)}; typed classes with no join: {len(no_join)} "
          f"({len(independent)} require check_paprika_movement.py); failed: {failed}")
    if args.require_all:
        for reason, groups in (("no row", missing), ("no join", no_join - independent)):
            if groups:
                console(f"FAILED: --require-all, {len(groups)} typed classes with {reason}: "
                        + ", ".join(g.rsplit(".", 1)[-1] for g in sorted(groups)), file=sys.stderr)
                failed += len(groups)
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
