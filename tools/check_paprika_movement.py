"""Check Paprika movement scale using independent world-space coordinates.

Use one export or a parent of exports. By default read the main stream.
The proxy opens at the origin and the two projectiles start attached.
Compare only coordinates related by a specific NetGUID and timestamp.
With --checkpoints also test the proxy's own snapshot spawn coordinates.
Exit 1 on a rejected row, a typed mismatch, a contradiction, or an anchor that
no whole-unit fit explains: `anchor_unmatched` above `anchor_bracketed` (a Pull
indicator between its last two moving samples).
See docs/DATA.md for the timing tolerance and negative controls.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import sys

import pyarrow as pa

from atomic_io import console
from export_scan import discover_exports
from replication_schema import registries
from validate_type_evidence import decode_exact, exported_value
from wire_bits import (VALUE_COLUMNS, ExactBits, check_typed_column, finite_vectors, iter_text_matches,
                       remember_checkpoint, require_u32_keys, same_coordinates, vector_text_matches)

ROOT = "/Game/Characters/Paprika/S0/Ability_"
PROXY = ROOT + "X/Actor_Paprika_X_ForceModuleProxy.Actor_Paprika_X_ForceModuleProxy_C"
PULL = ROOT + "E/Projectile_Paprika_E_RedirectPull_Underhand.Projectile_Paprika_E_RedirectPull_Underhand_C"
FLASH = ROOT + "Q/Projectile_Paprika_Q_RedirectFlash_Underhand.Projectile_Paprika_Q_RedirectFlash_Underhand_C"
PICKUP = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C"
INDICATOR = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C_ClassNetCache"
CNC = "_ClassNetCache"
MOVEMENT = "ReplicatedMovement"
PARENT = "AttachParent"
POINT = "Selected Point"
STOP = "MulticastStopProjectile"
HIT = "MulticastTriggerExplodeIndicator.IndicatorLocation"
PROJECTILES = (PULL, FLASH)
CLASSES = (*PROJECTILES, PROXY)
FIELDS = {MOVEMENT: (10, 2749104612), PARENT: (4, 3846863854), POINT: (15, 2469525580),
          STOP: (9, None), HIT: (0, 2537364069)}
COLUMNS = ["time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
           "group_path", "field_name", "handle", "compatible_checksum", "bit_count", "raw_bits", "value_str"]
SCALES = (1, 10, 100)
COUNTS = ("rows", "one_width", "compared", "typed_mismatches", "tracks", "aims", "anchors", "older_pickups",
          "pairs", "pair_1", "pair_10", "pair_100", "segments", "segment_1", "segment_10", "segment_100", "overlap_1",
          "aim_1", "aim_10", "aim_100", "anchor_1", "anchor_10", "anchor_100", "anchor_unmatched",
          "anchor_bracketed", "contradictions")


def impact_fit(p, velocity, indicator, scale, gap_ms):
    """Could one forward flight time land all three axes on the indicator?

    A location rounded to integer p has half a packed unit of uncertainty.
    For velocity v the rounding uncertainty adds t/2 at flight time t.
    Intersect six linear inequalities with the observed time interval.
    Allow up to two 128 Hz ticks before the stop and 1 ms timestamp rounding.
    """
    if not finite_vectors(p, velocity, indicator) or not any(velocity) or not 0 <= gap_ms <= 200:
        return False
    low, high = max(0.0, (gap_ms - 1) / 1000 - 2 / 128), (gap_ms + 1) / 1000
    for x, v, target in zip(p, velocity, indicator):
        for sign in (-1, 1):
            # sign * (x / scale + t * v - target) <= .5 / scale + t * .5
            coefficient = sign * v - 0.5
            limit = sign * (target - x / scale) + 0.5 / scale
            if coefficient > 0:
                high = min(high, limit / coefficient)
            elif coefficient < 0:
                low = max(low, limit / coefficient)
            elif limit < 0:  # v = +-0.5 leaves a constant inequality.
                return False
    return low <= high


def segment_fit(start, end, indicator, scale):
    """Does one fraction of the last segment fit every coordinate?

    Each packed endpoint can be off by half a unit. A convex combination
    has the same bound, including at the endpoints. Intersect the three
    allowed intervals to rule out separate fractions for different axes.
    """
    if not finite_vectors(start, end, indicator) or tuple(start) == tuple(end):
        return False
    low, high = 0., 1.
    for a, b, target in zip(start, end, indicator, strict=True):
        offset = scale * target - a
        if a == b:
            if abs(offset) > .5:
                return False
            continue
        u, v = (offset - .5) / (b - a), (offset + .5) / (b - a)
        low = max(low, min(u, v))
        high = min(high, max(u, v))
    return low <= high


def aim_fit(p, velocity, target, scale):
    if not finite_vectors(p, velocity, target) or not any(velocity):
        return False
    diff = tuple(t - x / scale for t, x in zip(target, p))
    time = sum(v * x for v, x in zip(velocity, diff)) / sum(v * v for v in velocity)
    return time > 0 and math.dist(diff, [time * v for v in velocity]) <= 5.0


def point_fit(p, point, scale, slack=0.0):
    return finite_vectors(p, point) and all(abs(x / scale - y) <= 0.5 / scale + slack for x, y in zip(p, point))


def _measure(counts, predicate, kind="anchor"):
    matches = [s for s in SCALES if predicate(s)]
    counts[kind + "s"] += 1
    for scale in matches:
        counts[f"{kind}_{scale}"] += 1
    counts["contradictions"] += bool(matches and 1 not in matches)
    if kind == "anchor":
        counts["anchor_unmatched"] += 1 not in matches
    return matches


def _track(group, rows, counts):
    """The launch point and the impact point are separate measurements."""
    track = rows[MOVEMENT]
    if not track:
        return
    counts["tracks"] += 1
    first, packet, (p, v) = track[0]
    parents = [ref for t, pk, ref in rows[PARENT] if (t, pk) == (first, packet)]
    if (len(rows[POINT]) == 1 and rows[POINT][0][:2] == (first, packet)
            and parents == [0] and abs(math.hypot(*v) - 3500) <= 1):
        _measure(counts, lambda s: aim_fit(p, v, rows[POINT][0][2], s), "aim")
    if len(rows[STOP]) != 1 or len(rows[HIT]) != 1:
        return
    stop, marker, point = rows[HIT][0]
    if rows[STOP][0][0] != stop:
        return
    last, packet, (p, v) = track[-1]
    if group == FLASH:
        # The final position may be sent after the indicator.
        if 0 <= last - stop <= 200:
            _measure(counts, lambda s: point_fit(p, point, s))
    elif 0 <= stop - last <= 200 and any(v):
        final = _measure(counts, lambda s: impact_fit(p, v, point, s, stop - last))
        # An indicator can lie behind the final moving sample. Test the
        # previous motion independently, even when the final sample fits.
        if len(track) < 2:
            return
        earlier, prior, (q, u) = track[-2]
        if (not earlier < last < stop or stop - earlier > 200 or u != v
                or not prior < packet < min(marker, rows[STOP][0][1])):
            return
        pair = _measure(counts, lambda s: impact_fit(q, u, point, s, stop - earlier), "pair")
        segment = _measure(counts, lambda s: s in pair and segment_fit(q, p, point, s), "segment")
        counts["overlap_1"] += 1 in segment and 1 in final
        counts["anchor_bracketed"] += 1 in segment and 1 not in final


def _movement(group, row, counts, compare):
    name, other = "RepMovementByte", "RepMovementShort"
    if group == PROXY:
        name, other = other, name
    counts["rows"] += 1
    raw, width = row["raw_bits"], row["bit_count"]
    value = decode_exact(raw, width, name)
    location = value["location"]
    if not location.get("scaled"):
        raise ValueError("unmeasured movement packing")
    try:
        decode_exact(raw, width, other)
    except ValueError:
        counts["one_width"] += 1
    if compare:
        # A zero position alone cannot select the scale. Check its rendering
        # and every other member exactly, without trying multiple divisors.
        expected = {**value, "location": location["packed"]}
        counts["compared"] += 1
        counts["typed_mismatches"] += exported_value(row, name) != expected
    return location["packed"], value["linear_velocity"]


def _field(row, counts, compare):
    g, n = row["group_path"], row["field_name"]
    if (row["handle"], row["compatible_checksum"]) != FIELDS[n] or type(row["bit_count"]) is not int:
        raise ValueError("field identity")
    raw, width = row["raw_bits"], row["bit_count"]
    projected = {k: row.get(k) for k in VALUE_COLUMNS}
    if n == MOVEMENT and g in CLASSES:
        check_typed_column(projected, "value_str", "movement projection")
        return _movement(g, row, counts[g], compare)
    if n == PARENT and g in (*PROJECTILES, PICKUP):
        reader = ExactBits(raw, width)
        value = reader.packed()
        reader.finish()
        check_typed_column(projected, "value_i64", "attachment projection", expected=value)
        return value
    if n == STOP and g in (PULL + CNC, FLASH + CNC) and width == 0 and raw in (None, b""):
        check_typed_column(projected, None, "stop projection")
        return None
    if (n == POINT and g in PROJECTILES) or (n == HIT and g == INDICATOR):
        value = decode_exact(raw, width, "VectorDouble")
        check_typed_column(projected, "value_str", "vector projection")
        if row["value_str"] is not None and not vector_text_matches(row["value_str"], value):
            raise ValueError("vector disagreement")
        return value
    raise ValueError("unsupported field")


def inspect(export, counts, compare):
    guids, classes = registries(export, False)
    actors, registry = classes[None], guids[None]
    opens = defaultdict(list)
    columns = ["actor_net_guid", "time_ms", "channel_index", "spawn_x", "spawn_y", "spawn_z"]
    for i, row in iter_text_matches(export / "actors.parquet", columns, event="open", class_path=PICKUP):
        require_u32_keys(i, row, "actors", *columns[:3])
        key = row["actor_net_guid"], row["channel_index"]
        opens[key].append((row["time_ms"], tuple(row["spawn_" + axis] for axis in "xyz")))
    groups = [*CLASSES, PICKUP, INDICATOR, PULL + CNC, FLASH + CNC]
    rows = iter_text_matches(export / "fields.parquet", COLUMNS, optional=VALUE_COLUMNS[:-1],
                             group_path=groups, field_name=FIELDS)
    tracks = defaultdict(lambda: defaultdict(list))
    moves, attachments = defaultdict(list), defaultdict(list)
    rejected = 0
    for _, row in rows:
        if not same_coordinates(row, row):
            rejected += 1
            continue
        actor, channel = row["actor_net_guid"], row["channel_index"]
        group, name = row["group_path"], row["field_name"]
        time, packet = row["time_ms"], row["packet_id"]
        cls, obj = actors.get(actor), row["object_net_guid"]
        if group == INDICATOR:
            if cls not in PROJECTILES:
                continue
            if registry.get(obj) != ("GrenadeExplodeIndicator", actor):
                rejected += 1
                continue
        elif cls != group.removesuffix(CNC) or obj is not None:
            rejected += 1
            continue
        try:
            value = _field(row, counts, compare)
        except ValueError:
            rejected += 1
            continue
        if group == PROXY:
            moves[actor, time].append(value[0])
        elif group == PICKUP:
            if actors.get(value) == PROXY:
                attachments[value, time].append(opens[actor, channel])
        else:
            tracks[cls, actor, channel][name].append((time, packet, value))
    for (cls, _, _), evidence in tracks.items():
        _track(cls, evidence, counts[cls])
    for key, candidates in attachments.items():
        if len(candidates) != 1 or len(candidates[0]) != 1 or len(moves[key]) != 1:
            continue
        opened, point = candidates[0][0]
        if opened != key[1]:
            counts[PROXY]["older_pickups"] += opened < key[1]
        elif finite_vectors(point) and math.hypot(*point) >= 50:
            _measure(counts[PROXY], lambda s: point_fit(moves[key][0], point, s, 0.06))
    return rejected


def inspect_checkpoints(export, counts, compare):
    """A snapshot can open a proxy away from the main-stream origin."""
    keys = ["checkpoint_index", "actor_net_guid", "channel_index", "time_ms"]
    opens = defaultdict(list)
    labels = {}
    actors = iter_text_matches(export / "checkpoint_actors.parquet", [*keys, "spawn_x", "spawn_y", "spawn_z"],
                               optional=("checkpoint_id",), event="open", class_path=PROXY)
    for i, row in actors:
        require_u32_keys(i, row, "checkpoint_actors", *keys)
        if "checkpoint_id" in row and not remember_checkpoint(labels, row):
            raise ValueError("invalid or conflicting checkpoint_id")
        opens[tuple(row[k] for k in keys)].append(tuple(row["spawn_" + axis] for axis in "xyz"))
    fields = iter_text_matches(export / "checkpoint_fields.parquet", ["checkpoint_index", *COLUMNS],
                               optional=("checkpoint_id", *VALUE_COLUMNS[:-1]), group_path=PROXY, field_name=MOVEMENT)
    rejected = 0
    for _, row in fields:
        key = tuple(row[k] for k in keys)
        if (type(key[0]) is not int or ("checkpoint_id" in row and not remember_checkpoint(labels, row))
                or not same_coordinates(row, row) or row["object_net_guid"] is not None or len(opens[key]) != 1):
            rejected += 1
            continue
        point, = opens.pop(key)
        try:
            p, _ = _field(row, {PROXY: counts}, compare)
        except ValueError:
            rejected += 1
            continue
        if finite_vectors(point) and math.hypot(*point) >= 50:
            _measure(counts, lambda s: point_fit(p, point, s, 0.06))
    return rejected


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", type=Path, nargs="+")
    parser.add_argument("--require-all", action="store_true", help="require anchors and width evidence for all three")
    parser.add_argument("--compare-typed", action="store_true", help="also check every exported movement value")
    parser.add_argument("--checkpoints", action="store_true", help="also check snapshot proxy spawns and movement")
    args = parser.parse_args(argv)
    counts = {g: Counter(dict.fromkeys(COUNTS, 0)) for g in CLASSES}
    snapshot = Counter(dict.fromkeys(COUNTS, 0))
    try:
        exports = discover_exports(args.roots)
        rejected = sum(inspect(export, counts, args.compare_typed) for export in exports)
        if args.checkpoints:
            rejected += sum(inspect_checkpoints(export, snapshot, args.compare_typed) for export in exports)
    except (OSError, ValueError, KeyError, pa.ArrowException) as error:
        console(f"paprika-movement: {error}", file=sys.stderr)
        return 2
    report = {"exports": len(exports), "classes": counts, "rejected": rejected}
    if args.checkpoints:
        report["checkpoint_proxy"] = snapshot
    print(json.dumps(report, sort_keys=True))
    all_counts = [*counts.values(), snapshot]
    if not rejected and not any(c["rows"] for c in all_counts):
        return 2
    insufficient = args.require_all and (
        any(not c["one_width"] or not c["anchor_1"] for c in counts.values())
        or any(not counts[g]["aim_1"] for g in PROJECTILES)
        or (args.checkpoints and not snapshot["anchor_1"]))
    return int(bool(rejected or insufficient or any(
        c["contradictions"] or c["typed_mismatches"] or c["anchor_unmatched"] > c["anchor_bracketed"]
        for c in all_counts)))


if __name__ == "__main__":
    raise SystemExit(main())
