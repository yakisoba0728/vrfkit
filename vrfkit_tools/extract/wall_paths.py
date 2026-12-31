"""Declared wall transforms and independent sparse point or live-chunk arrays."""
from __future__ import annotations

import math
from collections import Counter
from dataclasses import dataclass
from typing import NamedTuple

from ..parquet import Export
from ..parquet.ability_classes import ABILITY_CLASSES
from ..parquet.combat_abilities import check_array
from ..parquet.property_ids import chain_checksum
from ..parquet.export_scan import RELEASE_PREFIX, character_asset, release_builds
from ..parquet.inventory_slots import BUILDS, row_reference
from ..parquet.movement_evidence import Actors, Lifetime, Position
from ..parquet.parameters import CACHE, scalar, split_calls, transform
from ..parquet.reader import group_slots, match_labels, union
from ..parquet.replication_schema import main_declarations
from ..parquet.table_delta import check_delta
from ..wire import (ACTOR_COORDINATES, InputError, Vector, WireError, array_window, check_typed_column, exact_ref,
                    field_scope, require_field_keys, require_vector_double, same_coordinates)

METRICS = ("candidates transform_triple rejected actors projectile_links segments repeated_location vertical "
           "unaligned_previous unaligned_current").split()
TUNNEL, ANCHOR, SMOKE = ("MulticastAdd" + s for s in ("TunnelPoint", "Anchor", "SmokeScreenPoint"))
PROJECTILE = character_asset("Pandemic/S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision")
SPRINTER = character_asset("Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel")
MAGE = character_asset("Mage/S0/Ability_Q/GameObject_Mage_Q_WallManager")
FLAME = character_asset("Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production")
SCREEN = character_asset("Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager")


class Route(NamedTuple):
    name: str
    checksum: int
    releases: frozenset[str]
    arguments: tuple


def _transform(parent):
    result = []
    for name in ("Rotation", "Translation", "Scale3D"):
        kind = "FQuat" if name == "Rotation" else "FVector"
        checksum = chain_checksum(((parent, "FTransform"), (name, kind)))
        result.append(("249" if name == "Rotation" else name, checksum, "value_str"))
    return tuple(result)


VALVE = _transform("ValveSetTransform")
TAIL = (("ProjectileLocation", 3168914961, "value_str"), ("ValveDistance", 2659545020, "value_f64"),
        ("CreatingProjectile", 1904779440, "value_i64"))
ROUTES = {
    SPRINTER: Route(TUNNEL, 1127608755, release_builds(
        "11.07 12.01 12.02 12.03 12.05 12.06 12.07 13.01 13.02 13.04 13.05 13.06 13.08 13.10 13.11 china-13.11"),
        _transform("TransformPoint")),
    MAGE: Route(ANCHOR, 256808577, release_builds("12.00 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"), VALVE),
    FLAME: Route(SMOKE, 4206074434, release_builds(
        "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.08 12.09 "
        "13.01 13.02 13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11"), VALVE),
    SCREEN: Route(SMOKE, 4206074434, release_builds("11.09 12.00 12.06 12.09 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"),
                  VALVE + TAIL),
}
PATHS = {path + CACHE for path in ROUTES}
ARGUMENTS = {path + ":" + rule.name for path, rule in ROUTES.items()}
HEADS = {route.name + ".249" for route in ROUTES.values()}


def decode(run, build, actors, declared):
    start, first = run[0]
    if not same_coordinates(first, first):
        raise WireError("wall_coordinates")
    group = first["group_path"]
    path = group.removesuffix(CACHE)
    rule = ROUTES.get(path)
    if not rule or group != path + CACHE or build not in rule.releases:
        raise WireError("wall_route")
    if (first["object_net_guid"] is not None or first["handle"] != 1
            or declared.get(group, {}).get(1) != (rule.name, rule.checksum)):
        raise WireError("wall_dispatch")
    opening = actors.on_channel(first)
    if not opening or opening["class_path"] != path:
        raise WireError("wall_actor")
    if len(run) != len(rule.arguments):
        raise WireError("nonconsecutive")
    parameters = declared.get(path + ":" + rule.name, {})
    rows = []
    for slot, (name, crc, column) in enumerate(rule.arguments):
        i, row = run[slot]
        if (i != start + slot or not same_coordinates(row, first) or not field_scope(row, None)
                or row["field_name"] != rule.name + "." + name):
            raise WireError("nonconsecutive")
        if parameters.get(slot) != (name, crc) or row["compatible_checksum"] != crc:
            raise WireError("wrong_parent_seed" if slot < 3 else "wall_projectile_declaration")
        check_typed_column(row, column, "wall_projection")
        rows.append(row)
    rotation, translation, scale = map(transform, rows[:3])
    if math.hypot(*rotation) > 1:
        raise WireError("norm_exceeded")
    if any(rotation[:2]):
        raise WireError("non_yaw")
    if scale != (1., 1., 1.):
        raise WireError("non_unit_scale")
    tail = None
    if len(rows) > 3:
        guid = row_reference(rows[5])
        target = actors.at(guid, first)
        tail = dict(net_guid=guid, location=transform(rows[3]), valve_distance=scalar(rows[4], "d"),
                    class_confirmed=bool(target and target["class_path"] == PROJECTILE))
    return dict(first_row_ordinal=start, last_row_ordinal=run[-1][0], class_path=path, function=rule.name,
                ability_name=ABILITY_CLASSES[path].ability_name, rotation_xyz=rotation, translation=translation,
                scale=scale, projectile=tail, **{k: first[k] for k in ACTOR_COORDINATES})


def _direction(rotation):
    z = rotation[2]
    return 1 - 2 * z * z, 2 * z * math.sqrt(1 - z * z)


def _connect(point, prev, counts, directions):
    point["previous_row_ordinal"] = prev and prev["first_row_ordinal"]
    if directions:
        point.update(direction_xy=_direction(point["rotation_xyz"]), alignment=None)
    if not prev:
        return
    dx, dy, dz = (x - y for x, y in zip(point["translation"], prev["translation"], strict=True))
    length = math.hypot(dx, dy)
    if not math.isfinite(length) or not math.isfinite(dz):
        raise WireError("wall_displacement")
    if length == 0:
        counts["vertical" if dz else "repeated_location"] += 1
        return
    counts["segments"] += 1
    if directions:
        alignment = point["alignment"] = {}
        for key, item in (("previous", prev), ("current", point)):
            x, y = item["direction_xy"]
            dot = min(1., abs(x * (dx / length) + y * (dy / length)))
            alignment[key] = dot
            counts["unaligned_" + key] += dot <= .99


def build(source: Export, *, with_directions=False, array=list):
    declarations = main_declarations(source.info, paths=PATHS | ARGUMENTS)
    actors = Actors.read(source)
    counts = Counter(dict.fromkeys(METRICS, 0))
    last, clocks, points, refused = {}, {}, array(), array()
    prefixes = {r.name + "." for r in ROUTES.values()}
    rows = source.fields(prefixes=prefixes, mask=group_slots(PATHS, [1]))
    for run in split_calls(rows, HEADS):
        counts["candidates"] += 1
        for i, row in run:
            require_field_keys(i, row)
        actor = run[0][1]["actor_net_guid"]
        try:
            point = decode(run, source.build, actors, declarations)
            stamp = point["time_ms"], point["packet_id"]
            if actor in clocks and any(old > new for old, new in zip(clocks[actor], stamp, strict=True)):
                raise WireError("wall_order")
            _connect(point, last.get(actor), counts, with_directions)
        except WireError as exc:
            for _, row in run:
                last.pop(row["actor_net_guid"], None)
            refused.append(dict(first_row_ordinal=run[0][0], last_row_ordinal=run[-1][0], reason=str(exc)))
            continue
        last[actor], clocks[actor] = point, stamp
        counts["projectile_links"] += bool(point["projectile"] and point["projectile"]["class_confirmed"])
        points.append(point)
    counts.update(actors=len(clocks), transform_triple=len(points), rejected=len(refused))
    return dict(schema_version=1, with_directions=with_directions, points=points, rejected=refused, counts=dict(counts))


WAVE = character_asset("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave")
CHUNK = character_asset("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk")
REWIND = character_asset("Terra/S0/Ability_E/Ability_Terra_E_RewindTime")
MISSILE = character_asset("Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile")
LISTS = {
    WAVE: (15, "AliveChunks", 2654240405, 2056926411, ROUTES[MAGE].releases),
    REWIND: (63, "RewindPath", 2339181609, 4092020915, release_builds(
        "11.07 11.09 12.01 12.02 12.04 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11 china-13.11")),
    MISSILE: (62, "CurrentPathPoints", 1988749543, 2806934028,
              release_builds("12.05 12.08 13.01 13.02 13.04 13.05 13.10 13.11")),
}


class Projectile(NamedTuple):
    reference: int
    location: Vector
    valve_distance: float
    target: Lifetime | None


@dataclass(frozen=True, slots=True)
class Point:
    lifetime: Lifetime
    first: Position
    last_row: int
    function: str
    rotation_xyz: Vector
    translation: Vector
    scale: Vector
    projectile: Projectile | None
    previous_row: int | None

    @property
    def direction_xy(self):
        return _direction(self.rotation_xyz)


class Sample(NamedTuple):
    index: int
    at: Position
    location: Vector | None
    reference: int | None
    target: Lifetime | None


@dataclass(frozen=True, slots=True)
class Window:
    lifetime: Lifetime
    at: Position
    edits: tuple[Sample, ...]
    slots: tuple[Sample | None, ...]

    def live_chunks(self):
        return (v for v in self.slots if v and v.target and v.target.includes(self.at))


class Refusal(NamedTuple):
    first_row: int
    last_row: int
    reason: str


@dataclass(frozen=True, slots=True)
class History:
    points: tuple[Point, ...]
    windows: tuple[Window, ...]
    rejected: tuple[Refusal, ...]

    def for_actor(self, actor):
        return (point for point in self.points if point.lifetime.actor == actor)

    def paths(self, actor):
        return (window for window in self.windows if window.lifetime.actor == actor)

    def segments(self):
        index = {p.first.row: p for p in self.points}
        for p in self.points:
            previous = index.get(p.previous_row)
            if previous and previous.lifetime == p.lifetime and previous.translation[:2] != p.translation[:2]:
                yield previous, p

def _target(actors, actor, at, expected):
    live = actors.at(actor, at.clock())
    if actor and not actor & 1 and live and live["class_path"] == expected:
        return Lifetime.read(actors, actor)
    return None


def _point(actors, record):
    at = Position.read(record["first_row_ordinal"], record)
    tail = record["projectile"]
    projectile = None
    if tail:
        guid = tail["net_guid"]
        projectile = Projectile(guid, tail["location"], tail["valve_distance"], _target(actors, guid, at, PROJECTILE))
    return Point(Lifetime.read(actors, at.actor), at, record["last_row_ordinal"], record["function"],
                 record["rotation_xyz"], record["translation"], record["scale"], projectile, record["previous_row_ordinal"])


def _lists(source):
    import pyarrow.compute as pc

    visible = union(match_labels("group_path", LISTS), match_labels("field_name", [rule[1] for rule in LISTS.values()]))
    return source.fields(mask=lambda b: pc.and_kleene(pc.is_null(b["object_net_guid"]), visible(b)))


def _slot(path, build):
    if path == REWIND:
        if build == RELEASE_PREFIX + "11.09":
            return 64
        if build == RELEASE_PREFIX + "12.09":
            return 62
    return LISTS[path][0]


def _path(i, row, build, actors, declarations, previous):
    path, actor = row["group_path"], row["actor_net_guid"]
    _, name, crc, child, builds = LISTS[path]
    if build not in builds:
        raise WireError("path_build")
    slot = _slot(path, build)
    members = declarations.get(path, {})
    live = actors.on_channel(row)
    if (not live or live["class_path"] != path or row["object_net_guid"] is not None or actor & 1
            or not same_coordinates(row, row) or row["field_name"] != name or row["handle"] != slot
            or row["compatible_checksum"] != crc or members.get(slot) != (name, crc)
            or members.get(slot + 1) != (name, child)):
        raise WireError("path_identity")
    check_typed_column(row, "value_str", "path_projection")
    at, life = Position.read(i, row), Lifetime.read(actors, actor)
    if previous and (not at.follows(previous.at) or previous.at.row == i or life != previous.lifetime):
        raise WireError("path_clock")
    delta, trailer = array_window(row["raw_bits"], row["bit_count"], {slot + 1}, canonical=True)
    if trailer or len(delta.leaves) != delta.elements:
        raise WireError("path_window")
    if path == MISSILE:
        check_array(row, "path_projection", delta=delta)
    slots = list(previous.slots[:delta.capacity]) if previous else []
    slots.extend([None] * (delta.capacity - len(slots)))
    edits = []
    for index, _, width, raw in delta.leaves:
        if path == WAVE:
            target = exact_ref(raw, width)
            if target & 1:
                raise WireError("chunk_static")
            sample = Sample(index, at, None, target, _target(actors, target, at, CHUNK))
        else:
            xyz = require_vector_double(raw, width, "effect_vector_width", "effect_vector_value")
            sample = Sample(index, at, xyz, None, None)
        edits.append(sample)
        slots[index] = sample
    if path != MISSILE:
        def member(leaf):
            sample = slots[leaf.index]
            return name, sample.reference if path == WAVE else sample.location

        check_delta(row, delta, member, "path_projection")
    refs = [p.reference for p in slots if p and p.reference]
    if len(refs) != len(set(refs)):
        raise WireError("chunk_duplicate")
    return Window(life, at, tuple(edits), tuple(slots))


def evidence(root) -> History:
    source = root if isinstance(root, Export) else Export.open(root)
    if source.build not in BUILDS:
        raise WireError("path_build")
    report = build(source)
    actors = Actors.read(source)
    points = tuple(_point(actors, row) for row in report["points"])
    errors = [Refusal(row["first_row_ordinal"], row["last_row_ordinal"], row["reason"]) for row in report["rejected"]]
    declarations = main_declarations(source.info, paths=LISTS)
    windows, previous = [], {}
    for i, row in _lists(source):
        require_field_keys(i, row)
        actor, path = row["actor_net_guid"], row["group_path"]
        if path not in LISTS:
            path = (actors.on_channel(row) or {}).get("class_path")
            if path not in LISTS:
                continue
        if row["field_name"] != LISTS[path][1] and row["handle"] != _slot(path, source.build):
            continue
        try:
            if path != row["group_path"]:
                raise WireError("path_identity")
            previous[actor] = _path(i, row, source.build, actors, declarations, previous.get(actor))
            windows.append(previous[actor])
        except InputError as exc:
            previous.pop(actor, None)
            errors.append(Refusal(i, i, str(exc)))
    return History(points, tuple(windows), tuple(sorted(errors)))
