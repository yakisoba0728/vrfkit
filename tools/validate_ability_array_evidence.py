"""Independently inspect two observed ability DynamicArray wire payloads.

Usage: python tools/validate_ability_array_evidence.py EXPORT_DIR [...]
The input directories contain fields.parquet. Every matching parent is checked
for explicit array/element terminators, exact bit consumption, known member
handles, and the member widths the descriptors declare (pinned in ROUTES).
Blind member handles are read from each export's manifest by name and checksum
(older builds swap EffectID and SourceID). Predicted paths require ordered
complete points with strictly increasing times from zero. Exit 1 on any
failure, else 2 when no export holds a row of either route.
"""

from __future__ import annotations

import argparse
from collections import Counter
import math
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import console, load_manifest
from blind_manager import shape_issue
from replication_schema import main_declarations
from validate_type_evidence import Bits, fname
from wire_bits import (FIELD_LABELS, GROUP_COORDINATES, OBJECT_COORDINATES, VALUE_COLUMNS, array_window, iter_selected,
                       require_field_keys, require_u32_keys, same_number, text_mask,
                       valid_window, vector_text)

BLINDS = ("/Script/ShooterGame.BlindManagerComponent", "ActiveBlinds", 3853965310)
PATH = ("/Script/ShooterGame.PrecalculatedProjectileMovementComponent_ClassNetCache",
        "MulticastSetPath.NetworkedProjectilePath", 2930105559)
PATH_GROUP = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent:MulticastSetPath"

#: route -> {member handle: (name, allowed widths, declared checksum)}. The blind
#: handles are the 13.x order; `declared_specs` reads each export's own.
ROUTES = {
    BLINDS: {
        3: ("BlindId", (32,), 2836858544),
        4: ("EffectID", (64,), 3321413110),
        5: ("SourceID", (9, 297), 4130766059),  # an FName: hardcoded "None" or a string
        6: ("bLocalEffect", (1,), 2802682995),
        7: ("bTransient", (1,), 815378154),
        8: ("InitialDuration", (32,), 1370668337),
        9: ("StartNetMovementTime", (32,), 2358118895),
        10: ("BlindConfig", (16,), 4121438116),
        11: ("CausingActor", (8, 16, 24), 2370661694),
    },
    PATH: {
        1: ("ElapsedSeconds", (32,), None),
        2: ("Location", (192,), None),
        3: ("Velocity", (192,), None),
    },
}

#: route -> (label, manifest group, {handle: (name, checksum)} it must declare)
DECLARATIONS = {
    BLINDS[1]: ("BlindManager", BLINDS[0], {2: BLINDS[1:], **{
        handle: (name, checksum) for handle, (name, _, checksum) in ROUTES[BLINDS].items()}}),
    PATH[1]: ("MulticastSetPath", PATH_GROUP, {
        0: ("NetworkedProjectilePath", PATH[2]),
        1: ("Timestamp", 428236735),
        2: ("248", 3297288707),
        3: ("Velocity", 3164680651),
    }),
}


#: (path point?, member name) -> the handle `member_value` dispatches on.
CANONICAL = {(route == PATH, name): handle for route, members in ROUTES.items()
             for handle, (name, _, _) in members.items()}


class _MemberBits(Bits):
    REQUIRE_MINIMAL = True


def member_value(handle: int, data: bytes, width: int, path_point: bool):
    """`(column, value)` of one member window, read independently."""
    bits = _MemberBits(data, width)
    if path_point:
        result = ("value_f64", bits.ieee(32)) if handle == 1 else ("value_str", tuple(bits.ieee(64) for _ in range(3)))
    elif handle in (3, 4):
        # BlindId is uint32. EffectID's declaration is int64.
        number = bits.bits(width)
        if handle == 4 and number >= 1 << 63:
            number -= 1 << 64
        result = ("value_i64", number)
    elif handle == 5:
        result = ("value_str", fname(bits))
    elif handle in (6, 7):
        result = ("value_bool", bits.bit())
    elif handle in (8, 9):
        result = ("value_f64", bits.ieee(32))
    else:
        result = ("value_i64", bits.int_packed())
    if bits.remaining():
        raise ValueError(f"member {handle} consumed {bits.pos} of {width} bits")
    numbers = result[1] if isinstance(result[1], tuple) else (result[1],)
    if any(isinstance(n, float) and not math.isfinite(n) for n in numbers):
        raise ValueError(f"member {handle} is non-finite")
    return result


class PathPoint(NamedTuple):
    elapsed_seconds: float
    location: tuple[float, float, float]
    velocity: tuple[float, float, float]


def _prediction(size, children):
    if not size or len(children) != size * 3:
        raise ValueError(f"{len(children)} members for {size} path points")
    points = []
    leaves = iter(children.items())
    for index in range(size):
        values = []
        for name, _, _ in ROUTES[PATH].values():
            key, leaf = next(leaves)
            if key != f"{PATH[1]}[{index}].{name}":
                raise ValueError("path points or members out of order")
            values.append(leaf[-1])
        point = PathPoint(*values)
        if (not points and point.elapsed_seconds != 0
                or points and point.elapsed_seconds <= points[-1].elapsed_seconds):
            raise ValueError("path elapsed time must increase strictly from zero")
        points.append(point)
    return tuple(points)


def _decode(row, spec, *, build=None):
    raw, count = row["raw_bits"], row["bit_count"]
    if not valid_window(raw, count):
        raise ValueError("invalid raw_bits or bit_count")
    (size, seen, leaves), trailer = array_window(raw, count, spec, canonical=True)
    path_point = row["field_name"].startswith("MulticastSetPath.")
    if trailer and (path_point or seen):
        raise ValueError("only an empty ActiveBlinds delta admits a zero trailer")
    observations, children = Counter(), {}
    for index, handle, width, data in leaves:
        name, allowed, _ = spec[handle]
        if width not in allowed:
            raise ValueError(f"{name} width {width}, expected {allowed}")
        child_name = f"{row['field_name']}[{index}].{name}"
        column, value = member_value(CANONICAL[path_point, name], data, width, path_point)
        children[child_name] = (handle, width, data, column, value)
        observations[(handle, width)] += 1
    points = _prediction(size, children) if path_point else ()
    issue = None
    if not path_point:
        issue = shape_issue(size, seen, trailer, build=build, leaves=leaves if spec == ROUTES[BLINDS] else None)
        if len({j for j, *_ in leaves}) != seen:
            issue = "blind_profile_empty_item"
        elif any(a[:2] >= b[:2] for a, b in zip(leaves, leaves[1:])):
            issue = "blind_profile_member_order"
    return (seen, observations, children), points, issue


def inspect(row: dict, spec: dict) -> tuple[int, Counter, dict]:
    """Inspect array syntax, including unmeasured empty-delta layouts."""
    return _decode(row, spec)[0]


def inspect_blind(row, spec, *, build=None):
    """Return syntax observations and an independent measured-shape refusal, if any."""
    if (row.get("group_path"), row.get("field_name"), row.get("compatible_checksum")) != BLINDS:
        raise ValueError("wrong ActiveBlinds route")
    parsed, _, issue = _decode(row, spec, build=build)
    return parsed, issue


def projectile_path(row: dict) -> tuple[PathPoint, ...]:
    """Read the prediction in one MulticastSetPath parent, in wire order.

    For an export, check declared_specs first. Points are relative to the
    path start and do not establish observed positions, bounces or impacts.
    """
    if (row.get("group_path") != PATH[0] or row.get("field_name") != PATH[1]
            or type(row.get("compatible_checksum")) is not int or row["compatible_checksum"] != PATH[2]):
        raise ValueError("wrong projectile path route")
    return _decode(row, ROUTES[PATH])[1]


def _blind_spec(members: dict) -> dict:
    """`{wire handle: (name, widths, checksum)}` for one export's BlindManager."""
    handles = {}
    for handle, declaration in members.items():
        handles.setdefault(declaration, []).append(handle)
    wanted = [(BLINDS[1], None, BLINDS[2]), *ROUTES[BLINDS].values()]
    spec = {}
    for name, widths, checksum in wanted:
        found = handles.get((name, checksum), [])
        if len(found) != 1:
            raise ValueError(f"BlindManager {name} (checksum {checksum}) declared {len(found)} times")
        if widths:
            spec[found[0]] = (name, widths, checksum)
    return spec


def declared_specs(export: Path) -> tuple[dict, dict]:
    """Return route specifications and problems keyed by route or None for the manifest."""
    return _export_specs(export)[:2]


def _export_specs(export):
    specs = {PATH: ROUTES[PATH]}
    try:
        manifest = load_manifest(export)
        groups = main_declarations(manifest, paths={BLINDS[0], PATH_GROUP})
    except (OSError, TypeError, ValueError) as exc:
        return specs, {None: exc}, None
    problems = {}
    try:
        specs[BLINDS] = _blind_spec(groups[BLINDS[0]])
    except (KeyError, ValueError) as exc:
        problems[BLINDS] = exc
    label, group, wanted = DECLARATIONS[PATH[1]]
    observed = groups.get(group)
    if observed is None:
        problems[PATH] = KeyError(group)
    for handle, declaration in wanted.items():
        if observed is not None and observed.get(handle) != declaration:
            problems[PATH] = ValueError(f"{label} handle {handle}: {observed.get(handle)} != {declaration}")
            break
    return specs, problems, manifest.get("replay_build")


def compare_children(parent: dict, expected: dict, emitted: list[dict]) -> None:
    if len(expected) != len(emitted):
        raise ValueError(f"{parent['field_name']}: {len(emitted)} emitted children, expected {len(expected)}")
    if any(parent.get(key) is not None for key in VALUE_COLUMNS):
        raise ValueError("unexpected typed value on raw array parent")
    require_field_keys(0, parent)
    require_u32_keys(0, parent, "array parent", "channel_index", "handle")
    path_point = parent["field_name"].startswith("MulticastSetPath.")
    for (name, (handle, width, raw, column, value)), child in zip(expected.items(), emitted):
        if child["field_name"] != name:
            raise ValueError(f"child path {child['field_name']} != {name}")
        if any(child[key] != parent[key] or type(child[key]) is not type(parent[key]) for key in GROUP_COORDINATES):
            raise ValueError(f"{name}: child context differs from parent")
        if type(child["handle"]) is not int or child["handle"] != (parent["handle"] if path_point else handle):
            raise ValueError(f"{name}: wrong exported handle {child['handle']}")
        if child["compatible_checksum"] is not None:
            raise ValueError(f"{name}: nested child has a top-level checksum")
        if not valid_window(child["raw_bits"], child["bit_count"], width) or child["raw_bits"] != raw:
            raise ValueError(f"{name}: child raw window differs from parent")
        if value is None or child[column] is None:
            raise ValueError(f"{name}: null typed value")
        if column == "value_str" and isinstance(value, tuple):
            text = child[column]
            actual = vector_text(text)
            if actual is None:
                raise ValueError(f"{name}: malformed vector {text!r}")
            if not all(map(same_number, actual, value)):
                raise ValueError(f"{name}: vector {actual} != {value}")
        elif (type(child[column]) is not type(value) or child[column] != value
              or isinstance(value, float) and not same_number(child[column], value)):
            raise ValueError(f"{name}: value {child[column]!r} != {value!r}")
        if any(child[key] is not None for key in VALUE_COLUMNS if key != column):
            raise ValueError(f"{name}: multiple typed columns")


def relevant_rows(export: Path, compare_typed: bool, *, with_ordinals=False):
    columns = ["group_path", "field_name", "compatible_checksum", "bit_count", "raw_bits"]
    if compare_typed:
        columns += [*OBJECT_COORDINATES, "handle", *VALUE_COLUMNS]
    parents = [key[1] for key in ROUTES]
    parent_names = pa.array(parents)

    def selected_names(names):
        mask = pc.is_in(names, value_set=parent_names)
        if compare_typed:
            for parent in parents:
                mask = pc.or_(mask, pc.starts_with(names, parent + "["))
        return mask

    def select(batch):
        return text_mask(batch, "field_name", selected_names)

    for i, row in iter_selected(export / "fields.parquet", columns, select, text_columns=FIELD_LABELS):
        yield (i, row) if with_ordinals else row


def check_export(export: Path, compare_typed: bool, *, require_blind_shape=False) -> tuple[bool, Counter]:
    """One export's report line; `(failed, inspected parent rows per route)`."""
    failed = False
    rows = Counter({key[1]: 0 for key in ROUTES})
    elements = Counter()
    members = Counter()
    typed = Counter({key[1]: 0 for key in ROUTES})
    shapes = Counter()
    pending = {key[1]: [] for key in ROUTES}
    specs, problems, build = _export_specs(export)
    routes = {key[:2]: key for key in ROUTES}
    seen = set()
    for i, row in relevant_rows(export, compare_typed, with_ordinals=True):
        if compare_typed:
            child_route = next(
                (key[1] for key in ROUTES if row["group_path"] == key[0] and row["field_name"] is not None
                 and row["field_name"].startswith(key[1] + "[")),
                None,
            )
            if child_route:
                pending[child_route].append((i, row))
                continue
        key = routes.get((row["group_path"], row["field_name"]))
        if key is None:
            continue
        seen.add(key)
        checksum = row["compatible_checksum"]
        if type(checksum) is not int or checksum != key[2]:
            failed = True
            console(f"{export}: {key[1]} invalid compatible_checksum")
            pending[key[1]].clear()
            continue
        if key not in specs:
            pending[key[1]].clear()
            continue
        try:
            if key == BLINDS:
                parsed, issue = inspect_blind(row, specs[key], build=build)
                shapes[issue or "measured"] += 1
                failed |= bool(issue and require_blind_shape)
            else:
                parsed = inspect(row, specs[key])
            count, observed, expected_children = parsed
            if compare_typed:
                emitted = pending[key[1]]
                compare_children(row, expected_children, [r for _, r in emitted])
                if any(j != i - len(emitted) + k for k, (j, _) in enumerate(emitted)):
                    raise ValueError("noncontiguous array children")
                typed[key[1]] += len(expected_children)
        except ValueError as exc:
            failed = True
            console(f"{export}: {key[1]} {row['bit_count']} bits: {exc}")
            pending[key[1]].clear()
            continue
        pending[key[1]].clear()
        rows[key[1]] += 1
        elements[key[1]] += count
        members.update({(key[1], handle, width): count for (handle, width), count in observed.items()})
    if compare_typed and any(pending.values()):
        failed = True
        console(f"{export}: orphan children: { {name: len(children) for name, children in pending.items()} }")
    for route, why in problems.items():
        if route is None or route in seen:
            failed = True
            console(f"{export}: declaration mismatch: {why}")
    console(f"{export}: rows={dict(rows)} elements={dict(elements)} "
            f"typed_children={dict(typed)} members={dict(members)} blind_shapes={dict(shapes)}")
    return failed, rows


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exports", nargs="+", type=Path)
    parser.add_argument("--require-routes", action="store_true", help="fail if either route has zero rows across all exports")
    parser.add_argument("--compare-typed", action="store_true", help="compare emitted child rows to an independent decode of parent raw bits")
    parser.add_argument("--require-blind-shape", action="store_true",
                        help="also require measured ActiveBlinds capacities, order and empty-update trailers")
    args = parser.parse_args(argv)
    failed = False
    total_rows = Counter()
    for export in args.exports:
        try:
            bad, rows = check_export(export, args.compare_typed, require_blind_shape=args.require_blind_shape)
        except (OSError, pa.ArrowException, KeyError, ValueError) as exc:
            failed = True
            console(f"{export}: cannot read: {exc}")
            continue
        failed |= bad
        total_rows.update(rows)
    if args.require_routes and any(total_rows[key[1]] == 0 for key in ROUTES):
        failed = True
        print(f"missing observed route: {dict(total_rows)}")
    if not failed and not sum(total_rows.values()):
        print("no ActiveBlinds or projectile path row in any export: nothing was checked")
        return 2
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
