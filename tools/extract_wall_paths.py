#!/usr/bin/env python3
"""Recover ordered wall and tunnel points from four split multicast RPCs.

The rotation carries exactly three coordinates. --with-directions checks
horizontal alignment using the positive square-root branch for the omitted
component. Absolute alignment cannot establish which way the wall faces.
"""
from __future__ import annotations

import math
from dataclasses import dataclass
from collections import Counter
from contextlib import closing
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from ability_classes import ABILITY_CLASSES
from ability_lineage import Lifetime, Position
from atomic_io import count_lines, load_manifest, run_json_cli
from checksum_model import CLASS_NET_CACHE, chain_checksum
from continuous_effects import split_calls
from continuous_values import scalar, transform, vector
from domain_report import closed_counts, source_files
from export_scan import character_asset, release_builds
from inventory_slots import BUILDS, row_reference
from movement_evidence import Actors
from replication_schema import main_declarations
from wire_bits import (FIELDS, FIELD_LABELS, InputError, WireError, array_window, check_typed_column,
                       exact_ref, field_scope, iter_selected, require_field_keys, same_coordinates, text_mask)

SCHEMA_VERSION = 1
COUNT_KEYS = ("candidates", "transform_triple", "rejected", "actors", "projectile_links",
              "segments", "repeated_location", "vertical", "unaligned_previous", "unaligned_current")
TUNNEL = "MulticastAddTunnelPoint"
ANCHOR = "MulticastAddAnchor"
SMOKE = "MulticastAddSmokeScreenPoint"
HEADS = {fn + ".249" for fn in (TUNNEL, ANCHOR, SMOKE)}
PROJECTILE = character_asset("Pandemic/S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision")


class Route(NamedTuple):
    function: str
    checksum: int
    builds: frozenset[str]
    members: tuple


def _members(parent):
    # The rendered FName index 249 denotes Rotation under this parent.
    return tuple((name, chain_checksum(((parent, "FTransform"), (field, kind))), "value_str")
                 for name, field, kind in (("249", "Rotation", "FQuat"),
                                           ("Translation", "Translation", "FVector"),
                                           ("Scale3D", "Scale3D", "FVector")))


VALVE = _members("ValveSetTransform")
EXTRA = (("ProjectileLocation", 3168914961, "value_str"), ("ValveDistance", 2659545020, "value_f64"),
         ("CreatingProjectile", 1904779440, "value_i64"))
ROUTES = {
    character_asset("Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel"):
        Route(TUNNEL, 1127608755, release_builds(
            "11.07 12.01 12.02 12.03 12.05 12.06 12.07 13.01 13.02 13.04 13.05 13.06 13.08 13.10 13.11 china-13.11"),
              _members("TransformPoint")),
    character_asset("Mage/S0/Ability_Q/GameObject_Mage_Q_WallManager"):
        Route(ANCHOR, 256808577, release_builds("12.00 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"), VALVE),
    character_asset("Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production"):
        Route(SMOKE, 4206074434, release_builds(
            "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 12.08 12.09 "
            "13.01 13.02 13.04 13.05 13.06 13.08 13.09 13.10 13.11 china-13.11"), VALVE),
    character_asset("Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager"):
        Route(SMOKE, 4206074434, release_builds(
            "11.09 12.00 12.06 12.09 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"), VALVE + EXTRA),
}
PATHS = {p + CLASS_NET_CACHE for p in ROUTES}
_OWNER_PATHS = pa.array(sorted(PATHS))
ARGUMENTS = {p + ":" + route.function for p, route in ROUTES.items()}


def _mask(batch):
    owners = text_mask(batch, "group_path", pc.is_in, _OWNER_PATHS)
    members = text_mask(batch, "field_name", pc.match_substring_regex,
                        r"^MulticastAdd(TunnelPoint|Anchor|SmokeScreenPoint)\.")
    return pc.or_kleene(members, pc.and_(owners, pc.equal(batch.column("handle"), 1)))


def decode(call, build, actors, declared):
    """Check one physically contiguous argument group, including the projectile tail."""
    index, first = call[0]
    if not same_coordinates(first, first):
        raise WireError("wall_coordinates")
    path = first["group_path"].removesuffix(CLASS_NET_CACHE)
    route = ROUTES.get(path)
    if not route or first["group_path"] != path + CLASS_NET_CACHE or build not in route.builds:
        raise WireError("wall_route")
    if first["object_net_guid"] is not None or first["handle"] != 1 or (
            declared.get(first["group_path"], {}).get(1) != (route.function, route.checksum)):
        raise WireError("wall_dispatch")
    opened = actors.on_channel(first)
    if not opened or opened["class_path"] != path:
        raise WireError("wall_actor")
    if len(call) != len(route.members):
        raise WireError("nonconsecutive")
    params = declared.get(path + ":" + route.function, {})
    rows = []
    for h, ((i, row), (name, checksum, column)) in enumerate(zip(call, route.members)):
        if (i != index+h or not same_coordinates(row, first) or not field_scope(row, None)
                or row["field_name"] != route.function + "." + name):
            raise WireError("nonconsecutive")
        if params.get(h) != (name, checksum) or row["compatible_checksum"] != checksum:
            raise WireError("wrong_parent_seed" if h < 3 else "wall_projectile_declaration")
        check_typed_column(row, column, "wall_projection")
        rows.append(row)

    rotation, xyz, scale = map(transform, rows[:3])
    if math.hypot(*rotation) > 1:
        raise WireError("norm_exceeded")
    if rotation[:2] != (0, 0):
        raise WireError("non_yaw")
    if scale != (1, 1, 1):
        raise WireError("non_unit_scale")
    point = {key: first[key] for key in ("time_ms", "packet_id", "actor_net_guid", "channel_index")}
    point.update(first_row_ordinal=index, last_row_ordinal=call[-1][0], class_path=path,
                 ability_name=ABILITY_CLASSES[path].ability_name, function=route.function,
                 rotation_xyz=rotation, translation=xyz, scale=scale, projectile=None)
    if len(rows) > 3:
        guid = row_reference(rows[5])
        found = actors.at(guid, first)
        point["projectile"] = dict(net_guid=guid, location=transform(rows[3]),
                                   valve_distance=scalar(rows[4], "<d", "value_f64"),
                                   class_confirmed=bool(found and found["class_path"] == PROJECTILE))
    return point


def _direction(rotation):
    z = rotation[2]
    return 1-2*z*z, 2*z*math.sqrt(1-z*z)


def _link(point, prior, counts, directions):
    point["previous_row_ordinal"] = prior and prior["first_row_ordinal"]
    if directions:
        point.update(direction_xy=_direction(point["rotation_xyz"]), alignment=None)
    if not prior:
        return
    x, y, z = (a-b for a, b in zip(point["translation"], prior["translation"]))
    length = math.hypot(x, y)
    if not math.isfinite(length) or not math.isfinite(z):
        raise WireError("wall_displacement")
    if not length:
        counts["vertical" if z else "repeated_location"] += 1
        return
    counts["segments"] += 1
    if directions:
        point["alignment"] = {}
        for role, item in (("previous", prior), ("current", point)):
            dx, dy = item["direction_xy"]
            dot = min(1., abs(dx * (x/length) + dy * (y/length)))
            point["alignment"][role] = dot
            counts["unaligned_" + role] += dot <= .99


def build(export, *, with_directions=False, array=list):
    manifest = load_manifest(export)
    declared = main_declarations(manifest, paths=PATHS | ARGUMENTS)
    actors = Actors.read(export)
    points, rejected = array(), array()
    counts, previous, clocks = Counter(), {}, {}
    fields = iter_selected(export / "fields.parquet", FIELDS, _mask,
                           probe_columns=["group_path", "field_name", "handle"],
                           require_columns=True, text_columns=FIELD_LABELS)
    with closing(fields):
        for call in split_calls(fields, HEADS):
            counts["candidates"] += 1
            for i, row in call:
                require_field_keys(i, row)
            i, first = call[0]
            actor = first["actor_net_guid"]
            try:
                point = decode(call, manifest["replay_build"], actors, declared)
                ms, packet = point["time_ms"], point["packet_id"]
                if actor in clocks and (clocks[actor][0] > ms or clocks[actor][1] > packet):
                    raise WireError("wall_order")
                _link(point, previous.get(actor), counts, with_directions)
            except WireError as error:
                for _, row in call:
                    previous.pop(row["actor_net_guid"], None)
                rejected.append(dict(first_row_ordinal=i, last_row_ordinal=call[-1][0], reason=str(error)))
                counts["rejected"] += 1
                continue
            previous[actor] = point
            clocks[actor] = ms, packet
            counts["transform_triple"] += 1
            if point["projectile"] and point["projectile"]["class_confirmed"]:
                counts["projectile_links"] += 1
            points.append(point)
    counts["actors"] = len(clocks)
    return dict(schema_version=SCHEMA_VERSION, counts=closed_counts(counts, COUNT_KEYS),
                with_directions=with_directions, points=points, rejected=rejected)


# The optional query keeps the v1 point columns and counts stable. Tidal Wave
# is a different actor and array from the Mage Q wall anchor RPC.
WAVE = character_asset("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave")
CHUNK = character_asset("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk")
REWIND = character_asset("Terra/S0/Ability_E/Ability_Terra_E_RewindTime")
MISSILE = character_asset("Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile")
LISTS = {
    WAVE: (15, "AliveChunks", 2654240405, 2056926411),
    REWIND: (63, "RewindPath", 2339181609, 4092020915),
    MISSILE: (62, "CurrentPathPoints", 1988749543, 2806934028),
}
PATH_BUILDS = {
    WAVE: release_builds("12.00 13.01 13.02 13.04 13.05 13.10 13.11 china-13.11"),
    REWIND: release_builds("11.07 11.09 12.01 12.02 12.04 12.09 13.01 13.02 13.04 13.05 13.06 13.10 13.11 china-13.11"),
    MISSILE: release_builds("12.05 12.08 13.01 13.02 13.04 13.05 13.10 13.11"),
}


def _slot(group, build):
    if group == REWIND:
        if build == "++Ares-Core+release-11.09":
            return 64
        if build == "++Ares-Core+release-12.09":
            return 62
    return LISTS[group][0]


Vec3 = tuple[float, float, float]


class Projectile(NamedTuple):
    reference: int
    location: Vec3
    valve_distance: float
    target: Lifetime | None


@dataclass(frozen=True, slots=True)
class Point:
    lifetime: Lifetime
    first: Position
    last_row: int
    function: str
    rotation_xyz: Vec3
    translation: Vec3
    scale: Vec3
    projectile: Projectile | None
    previous_row: int | None

    @property
    def direction_xy(self):
        """The positive omitted-component branch only. A facing is unproved."""
        return _direction(self.rotation_xyz)


class Sample(NamedTuple):
    index: int
    at: Position
    location: Vec3 | None
    reference: int | None
    # Only a live chunk on the correct class at the write. An unresolved
    # future target cannot become a link retroactively on the next resize.
    target: Lifetime | None


@dataclass(frozen=True, slots=True)
class Window:
    lifetime: Lifetime
    at: Position
    edits: tuple[Sample, ...]
    slots: tuple[Sample | None, ...]

    def live_chunks(self):
        return (s for s in self.slots if s and s.target and s.target.includes(self.at))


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
        return (p for p in self.points if p.lifetime.actor == actor)

    def paths(self, actor):
        return (p for p in self.windows if p.lifetime.actor == actor)

    def segments(self):
        """Successive, uninterrupted calls with nonzero horizontal displacement."""
        by_row = {p.first.row: p for p in self.points}
        for point in self.points:
            prev = by_row.get(point.previous_row)
            if (prev and prev.lifetime == point.lifetime and
                    prev.translation[:2] != point.translation[:2]):
                yield prev, point


def _target(actors, actor, at, path):
    opened = actors.at(actor, at.clock())
    if opened and opened["class_path"] == path and actor and not actor & 1:
        return Lifetime.read(actors, actor)
    return None


def _point(actors, row):
    actor = row["actor_net_guid"]
    at = Position.read(row["first_row_ordinal"], dict(row, object_net_guid=None))
    tail = row["projectile"]
    projectile = None
    if tail:
        target = _target(actors, tail["net_guid"], at, PROJECTILE)
        projectile = Projectile(tail["net_guid"], tail["location"], tail["valve_distance"], target)
    return Point(Lifetime.read(actors, actor), at, row["last_row_ordinal"], row["function"],
                 row["rotation_xyz"], row["translation"], row["scale"], projectile,
                 row["previous_row_ordinal"])


def _list_mask(batch):
    paths = text_mask(batch, "group_path", pc.is_in, pa.array(tuple(LISTS)))
    names = text_mask(batch, "field_name", pc.is_in, pa.array([m[1] for m in LISTS.values()]))
    return pc.and_(pc.is_null(batch["object_net_guid"]), pc.or_kleene(paths, names))


def _path(row, i, actors, declared, prior, build):
    group = row["group_path"]
    if build not in PATH_BUILDS[group]:
        raise WireError("path_build")
    h = _slot(group, build)
    _, key, crc, child = LISTS[group]
    schema = declared.get(group, {})
    op = actors.on_channel(row)
    if (not op or op["class_path"] != group or row["object_net_guid"] is not None
            or not same_coordinates(row, row) or row["actor_net_guid"] & 1
            or row["field_name"] != key or row["handle"] != h or row["compatible_checksum"] != crc
            or schema.get(h) != (key, crc) or schema.get(h + 1) != (key, child)):
        raise WireError("path_identity")
    check_typed_column(row, None, "path_projection")
    at = Position.read(i, row)
    if prior and (prior.at.packet_id > at.packet_id or prior.at.time_ms > at.time_ms
                  or prior.at.row >= i or prior.lifetime != Lifetime.read(actors, at.actor)):
        raise WireError("path_clock")
    (size, edits, leaves), trailer = array_window(row["raw_bits"], row["bit_count"], {h + 1}, canonical=True)
    if trailer or edits != len(leaves):
        raise WireError("path_window")
    slots = list(prior.slots[:size]) if prior else []
    slots += [None] * (size - len(slots))
    changed = []
    for index, _, width, raw in leaves:
        if group == WAVE:
            actor = exact_ref(raw, width)
            if actor & 1:
                raise WireError("chunk_static")
            entry = Sample(index, at, None, actor, _target(actors, actor, at, CHUNK))
        else:
            entry = Sample(index, at, vector(raw, width), None, None)
        changed.append(entry)
        slots[index] = entry
    refs = [s.reference for s in slots if s and s.reference]
    if len(set(refs)) != len(refs):
        raise WireError("chunk_duplicate")
    return Window(Lifetime.read(actors, at.actor), at, tuple(changed), tuple(slots))


def evidence(export: Path | str) -> History:
    """Return checked transforms and separate chunk or path updates in source order."""
    export = Path(export)
    manifest = load_manifest(export)
    if manifest["replay_build"] not in BUILDS:
        raise WireError("path_build")
    data = build(export)
    actors = Actors.read(export)
    points = tuple(_point(actors, row) for row in data["points"])
    refused = [Refusal(r["first_row_ordinal"], r["last_row_ordinal"], r["reason"])
               for r in data["rejected"]]
    declared = main_declarations(manifest, paths=set(LISTS))
    windows, latest = [], {}
    for i, row in iter_selected(export / "fields.parquet", FIELDS, _list_mask):
        path, actor = row["group_path"], row["actor_net_guid"]
        kind = LISTS.get(path)
        require_field_keys(i, row)
        if not kind:
            # A changed label on a known receiver breaks its inherited snapshot.
            opened = actors.on_channel(row)
            if not opened or opened["class_path"] not in LISTS:
                continue
            path = opened["class_path"]
            kind = LISTS[path]
        if row["handle"] != _slot(path, manifest["replay_build"]) and row["field_name"] != kind[1]:
            continue
        try:
            if row["group_path"] != path:
                raise WireError("path_identity")
            window = _path(row, i, actors, declared, latest.get(actor), manifest["replay_build"])
        except InputError as error:
            latest.pop(actor, None)
            refused.append(Refusal(i, i, str(error)))
            continue
        windows.append(window)
        latest[actor] = window
    return History(points, tuple(windows), tuple(sorted(refused)))


def summarize(document, out):
    yield from count_lines(document["counts"])
    yield f"wrote {out}"


def main(argv=None):
    return run_json_cli(__doc__, build, summarize, argv, spool_arrays=True,
                        sources=[Path(__file__).with_name(name) for name in source_files(__file__)],
                        switches={"with_directions": "compare optional yaw directions with adjacent positions"})


if __name__ == "__main__":
    raise SystemExit(main())
