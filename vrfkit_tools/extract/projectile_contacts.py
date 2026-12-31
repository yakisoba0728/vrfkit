"""Project verified plans and movement, retaining stop, replacement and invalid-row cuts."""
from __future__ import annotations

import math
import struct
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path
from typing import NamedTuple

from ..parquet import Export, match_labels
from ..parquet import validate_ability_array_evidence as arrays
from ..parquet.ability_classes import ABILITY_CLASSES
from ..parquet.export_scan import RELEASE_PREFIX, character_asset
from ..parquet.inventory_slots import BUILDS, actor_ref
from ..parquet.movement_evidence import Lifetime, Position
from ..parquet.parameters import CACHE, scalar, transform
from ..parquet.projectile_forecast import FORECAST, INITIALIZE, SEGMENTS, WARNINGS, Forecast, Forecasts
from ..parquet.roster import Roster
from ..parquet.validate_type_evidence import decode_exact, exported_value, rep_movement_location_scale
from ..wire import (InputError, Vector, WireError, check_typed_column, field_scope, require_field_keys,
                    same_coordinates, same_number)
from ._projectile_bolts import BOLTS, HEAD, ONE_SHOT, Cue, read_cue, rivals, terminal_hits

PATH = arrays.PATH[1]
STOP = "MulticastStopProjectile"
MAXIMUM = "MulticastOnMaximumRangeReached"
MOVEMENT = "ReplicatedMovement"
PRECALC, SPEED = arrays.PRECALC, "/Script/ShooterGame.FiniteSpeedMovementComponent"
PROJECTILES = frozenset(path for path, entry in ABILITY_CLASSES.items() if entry.actor_category == "projectile")
CURVES = {character_asset("Phoenix/S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced" + suffix)
          for suffix in ("", "_Right")}
HOOK = character_asset("Cable/S0/Ability_X/Actor_FishingHook")
WARNING = character_asset("Cable/S0/Ability_X/GameObject_FishingHook_BouncingTrajectoryWarning")
MISSILE = character_asset("Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile")
INDICATOR = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C"
INDICATORS = {"GrenadeExplodeIndicator": "generic", "GrenadeExplodeIndicator_Bounce": "bounce",
              "GrenadeExplodeIndicator_Destroy": "destroy"}
EXPLODE = "MulticastTriggerExplodeIndicator.IndicatorLocation"
STOP_SLOTS = {
    4: {"Projectile_Vampire_4_NearsightAoE_C", "Projectile_Clay_Q_Satchel_Arming_C",
        "Projectile_Wraith_4_Smoke_C", "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C"},
    5: {"Projectile_E_BountyHunter_Divebomb_C"},
    8: {"Projectile_Paprika_E_RedirectPull_C", "Projectile_Paprika_Q_RedirectFlash_C"},
    9: {"Projectile_Paprika_Q_RedirectFlash_Underhand_C", "Projectile_Paprika_E_RedirectPull_Underhand_C"},
}


class Motion(NamedTuple):
    at: Position
    location: Vector
    velocity: Vector

    @property
    def moving(self):
        return any(self.velocity)


class Refusal(NamedTuple):
    at: Position
    role: str
    reason: str
    projectile: int | None = None


class Prediction(NamedTuple):
    at: Position
    points: tuple[arrays.PathPoint, ...]
    children: str


class Stop(NamedTuple):
    at: Position
    handle: int


class Collision(NamedTuple):
    at: Position
    count: int
    previous: int | None
    initial: bool

    @property
    def delta(self):
        return self.count - self.previous if self.previous is not None and self.previous <= self.count else None


class Indicator(NamedTuple):
    at: Position
    role: str
    location: Vector


class Trail(NamedTuple):
    at: Position
    location: Vector


class Placement(NamedTuple):
    projectile: Lifetime
    reported: Indicator | Cue
    stop: Stop
    destination: Lifetime
    spawn: Vector
    instigator: int
    source_write: Position
    destination_write: Position
    direct_owner: bool
    shared_owner: bool


@dataclass(frozen=True, slots=True)
class History:
    projectiles: tuple[Lifetime, ...]
    paths: tuple[Prediction, ...]
    movement: tuple[Motion, ...]
    stops: tuple[Stop, ...]
    refused: tuple[Refusal, ...]
    collisions: tuple[Collision, ...]
    maximum_range: tuple[Position, ...]
    indicators: tuple[Indicator, ...]
    trails: tuple[Trail, ...]
    placements: tuple[Placement, ...]
    forecasts: tuple[Forecast, ...] = ()


def _select(roster, *, with_placements):
    import pyarrow as pa
    import pyarrow.compute as pc

    registry = roster.actors.opens
    all_ids, direct = (pa.array([actor for actor, opened in registry.items() if opened["class_path"] in allowed],
                                type=pa.uint32()) for allowed in (ABILITY_CLASSES, PROJECTILES | {WARNING}))
    identity = match_labels("field_name", ("Owner", "Instigator"))
    spatial = match_labels("field_name", (STOP, MAXIMUM, MOVEMENT, "NumCollisions", "TrailPosition", EXPLODE,
                                           WARNINGS, SEGMENTS), prefixes=(PATH, INITIALIZE + "."))
    # A hit is delivered to the replay controller, not the projectile channel.
    cues = None
    if with_placements and any(op["class_path"] in BOLTS for op in registry.values()):
        cues = match_labels("field_name", prefixes=(ONE_SHOT + ".",))

    def include(batch):
        actors = batch["actor_net_guid"]
        keep = pc.or_kleene(pc.and_kleene(identity(batch), pc.is_in(actors, value_set=all_ids)),
                            pc.and_kleene(spatial(batch), pc.is_in(actors, value_set=direct)))
        return pc.or_kleene(keep, cues(batch)) if cues else keep

    return include


def _groups(records):
    batch, role = [], None
    for i, row in records:
        require_field_keys(i, row)
        name = row["field_name"]
        if name.startswith(PATH):
            key, head = PATH, False
        elif name.startswith(INITIALIZE + "."):
            key, head = INITIALIZE, name.startswith(INITIALIZE + ".SegmentLocation_")
        elif name.startswith(ONE_SHOT + "."):
            key, head = ONE_SHOT, name == HEAD
        else:
            key, head = name, True
        if batch and (head or role != key or batch[-1][0] + 1 != i):
            yield role, batch
            batch = []
        role = key
        batch.append((i, row))
        if name == PATH:
            yield role, batch
            batch = []
    if batch:
        yield role, batch


def _owner(roster, at, component=None):
    obj = at.component
    if component is None:
        if obj is not None:
            raise WireError("actor_receiver")
    elif not obj or obj & 1 or obj == at.actor or roster.registry.get(obj) != (component, at.actor):
        raise WireError("component")


def _route(roster, row, group, handle, label, crc, *, column=None, rpc=False):
    target = group + CACHE if rpc else group
    if (row["group_path"] != target or row["handle"] != handle
            or roster.declared.get(target, {}).get(handle) != (label, crc)):
        raise WireError("function" if rpc else "property")
    if not rpc:
        if (row["field_name"], row["compatible_checksum"]) != (label, crc):
            raise WireError("property")
        check_typed_column(row, column, "projection")


def _children(parent, at, children, points):
    if not children:
        return "absent"
    if len(children) != 3 * len(points):
        return "invalid"
    for index, (row_number, row) in enumerate(children):
        point, member = divmod(index, 3)
        name = arrays.ROUTES[arrays.PATH][member + 1][0]
        if (row_number != at.row + index - len(children) or row["field_name"] != f"{PATH}[{point}].{name}"
                or row["compatible_checksum"] is not None or not same_coordinates(row, parent)
                or not field_scope(row, None)):
            return "invalid"
        try:
            actual = transform(row) if member else (scalar(row, "f"),)
            wanted = points[point][member] if member else (points[point].elapsed_seconds,)
            if not all(same_number(a, b) for a, b in zip(actual, wanted, strict=True)):
                return "invalid"
        except InputError:
            return "invalid"
    return "verified"


def _prediction(roster, row, path, at, children):
    _route(roster, row, PRECALC, 0, "MulticastSetPath", 2336552129, rpc=True)
    _owner(roster, at, "PrecalculatedProjectileMovement")
    check_typed_column(row, "value_str", "projection")
    declared = roster.declared.get(arrays.PATH_GROUP, {})
    if path not in CURVES or any(declared.get(i) != slot for i, slot in arrays.PATH_FIELDS.items()):
        raise WireError("path_declaration")
    try:
        points = arrays.projectile_path(row)
    except ValueError as exc:
        raise WireError("prediction") from exc
    return Prediction(at, points, _children(row, at, children, points))


def _motion(roster, row, path, at):
    _owner(roster, at)
    _route(roster, row, path, 10, MOVEMENT, 2749104612, column="value_str")
    if path == HOOK:
        raise WireError("unmeasured_movement")
    kind, scale = ("RepMovementShort", 100) if path == MISSILE else ("RepMovementByte", 1)
    try:
        decoded = decode_exact(row["raw_bits"], row["bit_count"], kind)
    except ValueError as exc:
        raise WireError("movement_bits") from exc
    projected = exported_value(row, kind)
    if not rep_movement_location_scale(decoded, projected, scales=(scale,)):
        raise WireError("movement_projection")
    return Motion(at, projected["location"], decoded["linear_velocity"])


def _indicator(roster, row, at, path):
    fn = EXPLODE.split(".")[0]
    _route(roster, row, INDICATOR, 0, fn, 370073493, rpc=True)
    label = roster.registry.get(at.component, (None, None))[0]
    role = INDICATORS.get(label)
    if not role or (role == "generic") == (path in BOLTS):
        raise WireError("indicator_role")
    _owner(roster, at, label)
    slot = ("IndicatorLocation", 2537364069)
    if roster.declared.get(INDICATOR + ":" + fn, {}).get(0) != slot or row["compatible_checksum"] != slot[1]:
        raise WireError("indicator_arg")
    return Indicator(at, role, transform(row))


def _stop_slot(path):
    label = path.rsplit(".", 1)[-1]
    return next((slot for slot, keys in STOP_SLOTS.items() if label in keys), 3)


class _Flights:
    def __init__(self, roster):
        self.roster = roster
        self.lives = {k: Lifetime.read(roster.actors, k) for k, op in roster.actors.opens.items()
                      if k and not k & 1 and k not in roster.actors.conflicts and op["class_path"] in PROJECTILES}
        self.clocks, self.counters = {}, {}
        self.paths, self.movement, self.stops, self.refused = [], [], [], []
        self.collisions, self.maximum, self.indicators, self.trails = [], [], [], []
        self.forecasts = Forecasts()
        self.cues = []
        self.writes = defaultdict(list)

    def _apply(self, key, at, row, rows):
        roster, actor = self.roster, at.actor
        opened = roster.actors.on_channel(row)
        if not opened or actor not in self.lives and key not in ("Owner", "Instigator", INITIALIZE):
            raise WireError("lifetime")
        if actor in self.clocks and not at.follows(self.clocks[actor]):
            raise WireError("order")
        self.clocks[actor] = at
        if not field_scope(row, None) or not same_coordinates(row, row):
            raise WireError("scope")
        path = opened["class_path"]
        if key in ("Owner", "Instigator"):
            if path != row["group_path"]:
                raise WireError("source_declaration")
            self.writes[actor, key].append((at, actor_ref(row, roster.declared)))
        elif key == MOVEMENT:
            self.movement.append(_motion(roster, row, path, at))
        elif key in (STOP, MAXIMUM):
            if key == STOP:
                _route(roster, row, path, _stop_slot(path), STOP, 3372807587, rpc=True)
                _owner(roster, at)
            else:
                _route(roster, row, SPEED, 0, MAXIMUM, 2432062835, rpc=True)
                _owner(roster, at, "FiniteSpeedMovement")
            if row["raw_bits"] not in (b"", None) or row["bit_count"] or row["compatible_checksum"] is not None:
                raise WireError("command_bits")
            check_typed_column(row, None, "projection")
            if key == STOP:
                self.stops.append(Stop(at, row["handle"]))
            else:
                self.maximum.append(at)
        elif key == PATH:
            plan = _prediction(roster, row, path, at, rows[:-1])
            self.paths.append(plan)
            if plan.children == "invalid":
                self.refused.append(Refusal(at, "path_children", "expansion", actor))
        elif key == EXPLODE:
            self.indicators.append(_indicator(roster, row, at, path))
        elif key == "NumCollisions":
            group = PRECALC if path in CURVES else SPEED
            _owner(roster, at, group.rsplit(".", 1)[1].removesuffix("Component"))
            _route(roster, row, group, 7, key, 4158096383, column="value_i64")
            prev = self.counters.get(actor)
            old = prev.count if prev and prev.at.component == at.component else None
            change = Collision(at, scalar(row, "I"), old, actor not in self.counters)
            self.counters[actor] = change
            self.collisions.append(change)
        elif key == "TrailPosition":
            if path not in BOLTS:
                raise WireError("trail_actor")
            _owner(roster, at)
            h = 14 if roster.build.startswith(RELEASE_PREFIX + "11.") else 15
            _route(roster, row, path, h, key, 3110715024, column="value_str")
            self.trails.append(Trail(at, transform(row)))
        elif key == WARNINGS and path == HOOK:
            _owner(roster, at)
            _route(roster, row, path, 16, key, 2680460988, column="value_str")
            self.forecasts.references(at, row, roster.declared[path])
        elif key == SEGMENTS and path == HOOK:
            _owner(roster, at)
            _route(roster, row, path, 2, FORECAST, 1352128170, rpc=True)
            self.forecasts.forecast(at, row, roster.declared.get(path + ":" + FORECAST, {}))
        elif key == INITIALIZE and path == WARNING:
            _owner(roster, at)
            _route(roster, row, path, 0, key, 4102054705, rpc=True)
            self.forecasts.initialize(at, rows, roster.declared.get(path + ":" + key, {}))
        else:
            raise WireError("route")

    def add(self, key, rows):
        index, row = rows[-1 if key == PATH else 0]
        at = Position.read(index, row)
        if key == ONE_SHOT:
            try:
                if cue := read_cue(self.roster, self.lives, rows):
                    self.cues.append(cue)
            except InputError as exc:
                for actor in rivals(rows, self.lives):
                    self.refused.append(Refusal(at, key, str(exc), actor))
            return
        try:
            self._apply(key, at, row, rows)
        except InputError as exc:
            self.refused.append(Refusal(at, key, str(exc), at.actor if at.actor in self.lives else None))
            if key in ("Owner", "Instigator"):
                self.writes[at.actor, key].append((at, None))
            if key == "NumCollisions":
                self.counters[at.actor] = None


def build(root: Path, *, with_placements=True) -> History:
    source = Export.open(root)
    if source.build not in BUILDS:
        raise WireError("projectile_build")
    roster = Roster.read(source)
    reader = _Flights(roster)
    for key, observations in _groups(source.fields(mask=_select(roster, with_placements=with_placements))):
        reader.add(key, observations)
    placements = tuple(_placements(source, reader)) if with_placements else ()
    return History(tuple(reader.lives.values()), tuple(reader.paths), tuple(reader.movement), tuple(reader.stops),
                   tuple(reader.refused), tuple(reader.collisions), tuple(reader.maximum), tuple(reader.indicators),
                   tuple(reader.trails), placements, tuple(reader.forecasts.finish(roster.actors)))


_PLACED = {
    "Aggrobot_C_ExplodeyPatch": "Patch_Aggrobot_C_ExplodeyPatch",
    "Breach_4_FusionBlast": "GameObject_Breach_4_FusionBlast",
    "Cashew_Q_ShellShockGrenade": "GameObject_Cashew_Q_ShellShockGrenade",
    "Cashew_Q_ShellShockGrenade_Bounce": "GameObject_Cashew_Q_ShellShockGrenade",
    "Clay_Q_Satchel_Arming": "GameObject_Clay_Q_Explosion",
    "Gumshoe_4_CageTrap": "Zone_Gumshoe_4_Cage",
    "Gumshoe_Q_CageTrap": "GameObject_Gumshoe_Q_CageTrap",
    "Hunter_4_ExplosiveBolt": "GameObject_Hunter_4_ExplosiveBolt_Explosion",
    "Hunter_4_ExplosiveBolt_PrototypeBalance": "GameObject_Hunter_4_ExplosiveBolt_Explosion_PrototypeBalance",
    "Hunter_Q_RevealBolt": "GameObject_Hunter_Q_SonarBolt",
    "Mage_4_SplashGrenade": "GameObject_Mage_4_SplashGrenade",
    "NetToss": "Patch_NetToss",
    "Nox_BarbedWire": "GameObject_Nox_BarbedWire",
    "Pandemic_Q_AcidGrenade": "Patch_Pandemic_AcidMolotov_NewMolotov",
    "Paprika_E_RedirectPull": "GameObject_Paprika_E_RedirectPullArea",
    "Paprika_X_FullBendPop": "GameObject_Paprika_X_LevitateZone",
    "Phoenix_4_Molotov_Production": "Patch_Phoenix_MolotovFire",
    "Pine_Q_TrapGrenadeUnderhand": "GameObject_Pine_Q_SeizeTrap",
    "Pine_Q_TrapGrenade": "GameObject_Pine_Q_SeizeTrap",
    "Q_BountyHunter_TetherGrenade_SphereExpansion": "GameObject_Q_BountyHunter_Tether_SphereExpansion",
    "Sarge_E_SpeedStim": "GameObject_Sarge_E_SpeedStim",
    "Sarge_Q_Molotov_Production": "Patch_Sarge_Q_Molotov_Production",
    "Terra_C_TimeSlowGrenade": "GameObject_Terra_C_TimeSlowGrenade_Explosion",
    "Thorne_4_SlowFIeld_Production": "Patch_Thorne_4_SlowField_Production",
    "Thumper_Concuss": "GameObject_Thumper_Concuss",
    "Thumper_Heal": "GameObject_Thumper_Heal",
    "Wushu_4_Smoke": "GameObject_Wushu_4_SmokeZone",
}


def _spawn(value):
    tenth = math.copysign(math.floor(abs(value) * 10 + 0.5) / 10, value)
    return struct.unpack("<f", struct.pack("<f", tenth))[0]


def _origins(reader, stops, broken):
    for indicator in reader.indicators:
        if indicator.role == "generic":
            yield indicator.at, indicator.at.actor, indicator
    disputed = broken.union(r.projectile for r in reader.refused if r.role in (MAXIMUM, "NumCollisions", "TrailPosition"))
    for hit in terminal_hits(reader, stops, disputed):
        yield hit.first, hit.projectile.actor, hit


def _placements(source, reader):
    registry = reader.roster.actors
    origins, destinations, stops = defaultdict(list), defaultdict(list), defaultdict(list)
    broken = {x.projectile for x in reader.refused if x.role in (STOP, EXPLODE, ONE_SHOT)}
    for stop in reader.stops:
        stops[stop.at.actor].append(stop)
    for at, actor, item in sorted(_origins(reader, stops, broken), key=lambda entry: entry[0].row):
        steps = reader.writes[actor, "Instigator"]
        if len(steps) != 1 or any(abs(v) > 1e37 for v in item.location):
            continue
        point, guid = steps[0]
        if (not guid or guid & 1 or not at.follows(point) or not registry.at(guid, point.clock())
                or not registry.at(guid, at.clock())):
            continue
        xyz = tuple(map(_spawn, item.location))
        if any(xyz):
            origins[item.role, guid, at.time_ms, xyz].append((actor, item, point))
    if not origins:
        return
    keys = ("spawn_x", "spawn_y", "spawn_z")
    for index, row in source.records("actors", ("actor_net_guid", *keys)):
        actor = row["actor_net_guid"]
        opening = registry.opens.get(actor)
        if (not opening or opening["physical_row_ordinal"] != index or actor in registry.conflicts
                or opening["class_path"] not in ABILITY_CLASSES or opening["class_path"] in PROJECTILES):
            continue
        xyz = tuple(row[k] for k in keys)
        if not any(xyz) or any(v is None or not math.isfinite(v) for v in xyz):
            continue
        for point, guid in reader.writes[actor, "Instigator"]:
            if guid and point.time_ms == opening["time_ms"]:
                destinations[guid, point.time_ms, xyz].append((point, xyz))
    for (_, guid, ms, location), candidates in origins.items():
        children = destinations.get((guid, ms, location), ())
        if len(candidates) != 1 or len(children) != 1:
            continue
        actor, signal, original = candidates[0]
        point, xyz = children[0]
        child = point.actor
        if actor in broken or len(stops[actor]) != 1 or len(reader.writes[child, "Instigator"]) != 1:
            continue
        launched, received = reader.lives[actor], Lifetime.read(registry, child)
        label = launched.path.split(".")[-1].removeprefix("Projectile_").removesuffix("_C")
        stop = stops[actor][0]
        if (stop.at.time_ms != ms or stop.at.packet_id >= received.packet_id or point.packet_id != received.packet_id
                or not registry.at(guid, point.clock()) or _PLACED.get(label) != received.path.split(".")[-1].removesuffix("_C")):
            continue
        before, after = (reader.writes[x, "Owner"] for x in (actor, child))
        owner = after[0][1] if len(after) == 1 else None
        same = bool(owner and len(before) == 1 and before[0][1] == owner)
        yield Placement(launched, signal, stop, received, xyz, guid, original, point, owner == actor, same)
