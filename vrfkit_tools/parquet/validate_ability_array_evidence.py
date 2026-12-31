"""Validate the ordering and raw overlap of blind deltas and predicted projectile paths."""
from __future__ import annotations

import math
from collections import Counter, defaultdict
from typing import NamedTuple

from ..wire import (GROUP_COORDINATES, VALUE_COLUMNS, InputError, WireError, array_window, is_u32,
                    require_field_keys, same_number, valid_window, vector_text_matches)
from ..wire.decode import Bits, fname
from .export_scan import RELEASE_PREFIX
from .reader import Export
from .replication_schema import main_declarations
from .table_delta import Float32, check_delta

BLINDS = ("/Script/ShooterGame.BlindManagerComponent", "ActiveBlinds", 3853965310)
PRECALC = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent"
PATH = (PRECALC + "_ClassNetCache", "MulticastSetPath.NetworkedProjectilePath", 2930105559)
PATH_GROUP = PRECALC + ":MulticastSetPath"
ROUTES = {
    PATH: {1: ("ElapsedSeconds", (32,), None), 2: ("Location", (192,), None), 3: ("Velocity", (192,), None)},
    BLINDS: dict(enumerate((
        ("BlindId", (32,), 2836858544), ("EffectID", (64,), 3321413110),
        ("SourceID", (9, 297), 4130766059), ("bLocalEffect", (1,), 2802682995), ("bTransient", (1,), 815378154),
        ("InitialDuration", (32,), 1370668337), ("StartNetMovementTime", (32,), 2358118895),
        ("BlindConfig", (16,), 4121438116), ("CausingActor", (8, 16, 24), 2370661694)), 3)),
}
BLIND_FIELDS = {2: BLINDS[1:], **{i: (n, crc) for i, (n, _, crc) in ROUTES[BLINDS].items()}}
PATH_FIELDS = {0: ("NetworkedProjectilePath", PATH[2]), 1: ("Timestamp", 428236735),
               2: ("248", 3297288707), 3: ("Velocity", 3164680651)}
DECLARATIONS = {BLINDS[1]: ("BlindManager", BLINDS[0], BLIND_FIELDS),
                PATH[1]: ("MulticastSetPath", PATH_GROUP, PATH_FIELDS)}
CANONICAL = {(key == PATH, entry[0]): i for key, layout in ROUTES.items() for i, entry in layout.items()}


class PathPoint(NamedTuple):
    elapsed_seconds: float
    location: tuple[float, float, float]
    velocity: tuple[float, float, float]


class _Member(Bits):
    REQUIRE_MINIMAL = True


def member_value(handle: int, data: bytes, width: int, path_point: bool):
    bits = _Member(data, width)
    if path_point and handle in (2, 3):
        column, value = "value_str", tuple(bits.ieee(64) for _ in range(3))
    elif path_point or handle in (8, 9):
        column, value = "value_f64", bits.ieee(32)
    elif handle in (6, 7):
        column, value = "value_bool", bits.bit()
    elif handle == 5:
        column, value = "value_str", fname(bits)
    elif handle in (3, 4):
        column, value = "value_i64", bits.read(width) if handle == 3 else bits.signed(width)
    else:
        column, value = "value_i64", bits.int_packed()
    if bits.remaining():
        raise WireError("ability array member width")
    if any(type(v) is float and not math.isfinite(v) for v in (value if isinstance(value, tuple) else (value,))):
        raise WireError("nonfinite ability array member")
    return column, value


def measured_blind(handle, value, *, indexed=False):
    if handle == 4 and value <= 0:
        raise WireError("blind_effect_id")
    if handle == 5 and value != ("0" if indexed else "DedicatedServerWorldSourceID"):
        raise WireError("effect_source_index" if indexed else "effect_source_name")
    if handle in (6, 7) and value:
        raise WireError("blind_effect_flag")
    if handle == 8 and value <= 0:
        raise WireError("blind_duration")
    if handle == 9 and (value < 0 or value * 128 % 1):
        raise WireError("blind_clock")
    if handle == 10 and not value & 1:
        raise WireError("blind_config")
    if handle == 11 and value & 1:
        raise WireError("blind_causer")


def _append(changed, leaves):
    if leaves is None:
        return (isinstance(changed, dict) and changed.keys() == {3}
                and changed[3].keys() == {spec[0] for spec in ROUTES[BLINDS].values()}
                and bool(changed[3]["CausingActor"]["value"]))
    if changed != 1 or [v[:2] for v in leaves] != [(3, h) for h in range(3, 12)]:
        return False
    try:
        for _, h, width, data in leaves:
            _, value = member_value(h, data, width, False)
            measured_blind(h, value)
            if h == 11 and not value:
                return False
    except ValueError:
        return False
    return True


def shape_issue(size, changed, extra_zero, *, build=None, leaves=None):
    if size > 3 and not (size == 4 and build == RELEASE_PREFIX + "13.11" and _append(changed, leaves)):
        return "blind_profile_capacity"
    if extra_zero != (size > 0 and not changed):
        return "blind_profile_extra_zero" if extra_zero else "blind_profile_missing_zero"
    return None


def blind_value(name, width, value):
    if name == "SourceID":
        return dict(index=int(value)) if width == 9 else dict(name=value, number=0)
    return Float32(value) if name in ("InitialDuration", "StartNetMovementTime") else value


def _parse(row, layout, build=None):
    delta, spare = array_window(row["raw_bits"], row["bit_count"], layout, canonical=True)
    prediction = row["field_name"].startswith("MulticastSetPath.")
    if spare and (prediction or delta.elements):
        raise WireError("unexpected ability array trailer")
    counts, members = Counter(), {}
    for index, slot, width, data in delta.leaves:
        key, widths, _ = layout[slot]
        if width not in widths:
            raise WireError("wrong ability member width")
        column, value = member_value(CANONICAL[prediction, key], data, width, prediction)
        counts[slot, width] += 1
        members[f"{row['field_name']}[{index}].{key}"] = slot, width, data, column, value
    points, problem = [], None
    if prediction:
        if delta.capacity == 0 or len(members) != 3 * delta.capacity:
            raise WireError("incomplete projectile path")
        for index in range(delta.capacity):
            if [item[:2] for item in delta.leaves[3 * index:3 * index + 3]] != [(index, h) for h in (1, 2, 3)]:
                raise WireError("path points or members out of order")
            point = PathPoint(*(members[f"{PATH[1]}[{index}].{label}"][-1] for label, _, _ in ROUTES[PATH].values()))
            if (not points and point.elapsed_seconds != 0
                    or points and point.elapsed_seconds <= points[-1].elapsed_seconds):
                raise WireError("path elapsed time must increase strictly from zero")
            points.append(point)
    else:
        problem = shape_issue(delta.capacity, delta.elements, spare, build=build,
                              leaves=delta.leaves if layout == ROUTES[BLINDS] else None)
        if len({leaf.index for leaf in delta.leaves}) != delta.elements:
            problem = "blind_profile_empty_item"
        elif any(a[:2] >= b[:2] for a, b in zip(delta.leaves, delta.leaves[1:])):
            problem = "blind_profile_member_order"

    def member(leaf):
        key = layout[leaf.handle][0]
        value = members[f"{row['field_name']}[{leaf.index}].{key}"][-1]
        if prediction:
            return PATH_FIELDS[leaf.handle][0], Float32(value) if leaf.handle == 1 else value
        return key, blind_value(key, leaf.width, value)

    check_delta(row, delta, member, "projection")
    return (delta.elements, counts, members), tuple(points), problem


def _route(row):
    return row.get("group_path"), row.get("field_name"), row.get("compatible_checksum")


def inspect(row, spec):
    return _parse(row, spec)[0]


def inspect_blind(row, spec, *, build=None):
    if _route(row) != BLINDS:
        raise WireError("wrong ActiveBlinds route")
    decoded, _, issue = _parse(row, spec, build)
    return decoded, issue


def projectile_path(row) -> tuple[PathPoint, ...]:
    if _route(row) != PATH or not is_u32(row.get("compatible_checksum")):
        raise WireError("wrong projectile path route")
    return _parse(row, ROUTES[PATH])[1]


def blind_spec(members):
    lookup = defaultdict(list)
    for slot, declaration in members.items():
        lookup[declaration].append(slot)
    if any(len(lookup[entry]) != 1 for entry in BLIND_FIELDS.values()):
        raise WireError("missing or ambiguous BlindManager declaration")
    return {lookup[BLIND_FIELDS[h]][0]: spec for h, spec in ROUTES[BLINDS].items()}


def declared_specs(export):
    specs, errors = {PATH: ROUTES[PATH]}, {}
    try:
        index = main_declarations(Export.open(export).info, paths=(BLINDS[0], PATH_GROUP))
    except (OSError, TypeError, ValueError) as exc:
        return specs, {None: exc}
    try:
        specs[BLINDS] = blind_spec(index[BLINDS[0]])
    except (KeyError, ValueError) as exc:
        errors[BLINDS] = exc
    if any(index.get(PATH_GROUP, {}).get(h) != entry for h, entry in PATH_FIELDS.items()):
        errors[PATH] = WireError("invalid projectile path declarations")
    return specs, errors


def compare_children(parent, expected, emitted):
    require_field_keys(0, parent)
    if not is_u32(parent["channel_index"]) or not is_u32(parent["handle"]):
        raise WireError("invalid array coordinates")
    # _parse has already checked the optional JSON against all raw members.
    if len(expected) != len(emitted) or any(parent.get(key) is not None for key in VALUE_COLUMNS if key != "value_str"):
        raise WireError("unexpected child count or typed array parent")
    for (key, (slot, width, raw, column, value)), child in zip(expected.items(), emitted, strict=True):
        wanted = parent["handle"] if parent["field_name"] == PATH[1] else slot
        if (child["field_name"] != key or child["compatible_checksum"] is not None
                or any(type(child[k]) is not type(parent[k]) or parent[k] != child[k] for k in GROUP_COORDINATES)
                or not is_u32(child["handle"]) or child["handle"] != wanted
                or not valid_window(child["raw_bits"], child["bit_count"], width) or child["raw_bits"] != raw):
            raise WireError("array child context or raw member differs")
        if [k for k in VALUE_COLUMNS if child[k] is not None] != [column]:
            raise WireError("wrong child projection")
        actual = child[column]
        if isinstance(value, tuple):
            valid = vector_text_matches(actual, value)
        else:
            valid = type(actual) is type(value) and actual == value and (type(value) is not float or same_number(actual, value))
        if not valid:
            raise WireError("child projection disagrees with raw member")


def relevant_rows(export, compare_typed, *, with_ordinals=False):
    source = Export.open(export, optional=True)
    names = [BLINDS[1], PATH[1]]
    columns = None if compare_typed else ("group_path", "field_name", "compatible_checksum", "raw_bits", "bit_count")
    for i, row in source.fields(names, prefixes=[n + "[" for n in names] if compare_typed else (), columns=columns):
        yield (i, row) if with_ordinals else row


def check_export(export, compare_typed, *, require_blind_shape=False):
    specs, errors = declared_specs(export)
    counts = Counter(dict.fromkeys((PATH[1], BLINDS[1]), 0))
    pending, failed = defaultdict(list), None in errors
    if failed:
        return True, counts
    build = Export.open(export).info.get("replay_build")
    for i, row in relevant_rows(export, compare_typed, with_ordinals=True):
        group, name, checksum = _route(row)
        route = next((r for r in ROUTES if r[0] == group and (name == r[1] or name.startswith(r[1] + "["))), None)
        if not route:
            continue
        if name != route[1]:
            pending[route].append((i, row))
            continue
        children = pending.pop(route, [])
        if route in errors or checksum != route[2] or not is_u32(checksum):
            failed = True
            if route not in specs or checksum != route[2]:
                continue
        try:
            (_, _, members), _, issue = _parse(row, specs[route], build)
            if require_blind_shape and issue:
                failed = True
            if compare_typed:
                compare_children(row, members, [c for _, c in children])
                if any(index != start for start, (index, _) in enumerate(children, i - len(children))):
                    raise WireError("noncontiguous array children")
            counts[name] += 1
        except (KeyError, InputError, ValueError):
            failed = True
    return failed or bool(pending), counts
