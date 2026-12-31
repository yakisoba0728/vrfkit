"""Receiver-specific literal state and reference evidence for activation windows."""
from __future__ import annotations

import re
import struct
from collections import defaultdict
from dataclasses import replace
from typing import NamedTuple

from ..wire import (ExactBits, InputError, WireError, array_window, check_typed_column, exact_ref, field_scope,
                    finite_vectors, require_field_keys, same_coordinates)
from .ability_classes import CHARACTER_CLASSES
from .property_ids import implied_parent
from .export_scan import RELEASE_PREFIX, character_asset as asset, release_builds
from .inventory_slots import BUILDS, SHIFTED, actor_ref, row_reference
from .movement_evidence import Lifetime, Position
from .parameters import CACHE, scalar, small
from .player_identity import GAME
from .table_delta import check_delta, check_json, edits_value

SCREEN = asset("Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager")
CLOUD = asset("Pandemic/S0/Ability_4/GameObject_Pandemic_4_SmokeZone")
GRENADE = asset("Pandemic/S0/Ability_4/Projectile_Pandemic_4_SmokeGrenade")
SCREEN_ITEM = asset("Pandemic/S0/Ability_E/Ability_Pandemic_E_SmokeScreen")
CLOUD_ITEM = asset("Pandemic/S0/Ability_4/Ability_Pandemic_4_SmokeGrenade")
WALL_FLAG, COMPONENT_FLAG, BURROW, DRAINING = "WallActivated", "IsActivated", "IsBurrowed", "IsFuelDraining"
DESTROY = "Multicast Destroy Smoke"
ACTIVATABLE = asset("States/ActivatableActorComponent")
CONCUSSABLE = asset("Components/Comp_Actor_Concussable")
BOT = asset("Killjoy/S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot")
BOT_HANDLE = {**dict.fromkeys("11.06 11.08 11.09 11.10".split(), 60), "12.00": 62,
              **dict.fromkeys("12.08 12.09 13.01 13.02 13.04 13.05 13.10 13.11".split(), 61)}
WIRES = {asset(f"Gumshoe/S0/Ability_{slot}/GameObject_Gumshoe_{slot}_TripWire{suffix}"): slot
         for suffix in ("", "_SecondWire") for slot in ("E", "4")}
BIND = asset("BountyHunter/S0/Ability_4/State_ActorTrailTargeting_BountyHunter")
TRACK = asset("BountyHunter/S0/Ability_4/Ability_BountyHunter_4_WolfHoundBendable")
TRAIL_PATH = asset("BountyHunter/S0/Global/Trails/Path_BountyHunter_Trail")
TRAILS = asset("BountyHunter/S0/Global/Trails/Comp_GameState_BountyHunter_TrailManager")
USER = asset("Paprika/S0/Ability_X/Comp_ForceProxyManagerUser")
ABILITY = asset("Paprika/S0/Ability_X/Ability_Paprika_X_FullBendPop")
ZONE = asset("Paprika/S0/Ability_X/GameObject_Paprika_X_LevitateZone")
MANAGER = asset("Paprika/S0/Ability_X/GameObject_Paprika_X_ForceProxyManager")
PLAYERS = "PlayerLevitatePositions"
PULL = asset("Paprika/S0/Ability_4/Ability_Paprika_4_PullBlast")
REFERENCES = {
    USER: ("ProxyManager", 2, 570240597, (MANAGER,)),
    PULL: ("Spawned Blast", 60, 1702104533, (asset("Paprika/S0/Ability_4/GameObject_Paprika_4_PullBlast"),)),
    BIND: ("TrailManager", 2, 1902105441, ()),
}
for _slot, _kind in (("E", "Pull"), ("Q", "Flash")):
    _stem = f"Paprika/S0/Ability_{_slot}/"
    _tails = [asset(_stem + f"Projectile_Paprika_{_slot}_Redirect{_kind}{s}") for s in ("", "_Underhand")]
    REFERENCES[asset(_stem + f"Ability_Paprika_{_slot}_Redirect{_kind}")] = "Projectile", 60, 1148466504, tuple(_tails)
SLOW = asset("Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production")
COMMANDS = {(SCREEN, "BeginBuildingWall"): (0, 3345657838), (CLOUD, DESTROY): (0, 4019404296),
            (SLOW, "MulticastBeginDissipate"): (1, 1395107725)}
for _h, _path in (
    (0, "Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large"),
    (0, "Phoenix/S0/Ability_4/Production/NewMolotov/Patch_Phoenix_MolotovFire"),
    (1, "AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch"),
    (0, "Sarge/S0/Ability_Molotov/Patch_Sarge_Q_Molotov_Production"),
    (0, "Pandemic/S0/Ability_Q/Patch_Pandemic_AcidMolotov_NewMolotov"),
    (0, "Cable/S0/Ability_4/Patch_Cable_4_NetToss"), (1, "Nox/S0/Ability_4/Patch_Nox_BarbedWire"),
    (0, "Cable/S0/Ability_4/Patch_NetToss"),
):
    COMMANDS[asset(_path), "BeginFadeOut"] = _h, 547761716
SMOKES = {asset(path) for path in (
    "Iris/S0/Ability_E/GameObject_Iris_E_Smoke", "Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke",
    "Sarge/S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW",
    "Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke",
    "Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS", "Wraith/S0/Ability_4/Zone_Wraith_4_Smoke")}
MACHINE = "/Script/ShooterGame.EquippableStateMachineComponent"
PRIMARY = {True: "TimedState_DelayBeforeFuelDrain", False: "DeactivateCooldown"}
FUEL = asset("Components/Comp_AbilityFuelSystem")
FUEL_SLOTS = {2: ("CurrentFuel", 2364527316), 3: (DRAINING, 2158500965)}
FUEL_ACTORS = {asset(p) for p in ("Pandemic/Pandemic_PC", "Sprinter/Sprinter_PC", "Guide/S0/Ability_4/Ability_Guide_4_Heal")}
NAMES = {WALL_FLAG, COMPONENT_FLAG, BURROW, DRAINING, "IsArmed", "Deployed", "ConcussLevel", "CurrentFuel", "200",
         "ProjectileStopped", "ProjectileThrown", "Trails", PLAYERS, *(n for _, n in COMMANDS),
         *(spec[0] for spec in REFERENCES.values())}


class Refusal(NamedTuple):
    first: Position
    role: str
    reason: str


class Reading(NamedTuple):
    at: Position
    role: str
    value: int | float | bool | str | None


class Reference(NamedTuple):
    at: Position
    role: str
    reference: int
    status: str
    target: Lifetime | None = None
    trail_write: Position | None = None


class Trail(NamedTuple):
    index: int
    reference: int
    path: Lifetime | None


class TrailWindow(NamedTuple):
    at: Position
    size: int
    writes: tuple[Trail, ...]


class Levitation(NamedTuple):
    at: Position
    index: int
    reference: int
    target: Lifetime | None
    start: tuple[float, float, float]
    floor: tuple[float, float, float]


def before(first, other):
    return other.row > first.row and other.follows(first)


def fuel_write(row, roster, *, scope=None):
    path, slot, actor, obj = (row[k] for k in ("group_path", "handle", "actor_net_guid", "object_net_guid"))
    origin = roster.actors.on_channel(row)
    if (roster.build not in BUILDS or path != FUEL or not field_scope(row, scope) or not same_coordinates(row, row)
            or not actor or actor & 1 or not origin or origin["class_path"] not in FUEL_ACTORS
            or not obj or obj & 1 or obj == actor or roster.registry.get(obj) != ("Comp_AbilityFuelSystem", actor)
            or slot not in FUEL_SLOTS or roster.declared.get(FUEL, {}).get(slot) != FUEL_SLOTS[slot]
            or FUEL_SLOTS[slot] != (row["field_name"], row["compatible_checksum"])):
        raise WireError("fuel_identity")
    check_typed_column(row, "value_f64" if slot == 2 else "value_bool", "fuel_projection")
    return scalar(row, "d") if slot == 2 else small(row, 1, boolean=True)


def _field(roster, row, handle, key, checksum, column):
    if ((row["handle"], row["field_name"], row["compatible_checksum"]) != (handle, key, checksum)
            or roster.declared.get(row["group_path"], {}).get(handle) != (key, checksum)):
        raise WireError("phase_declaration")
    check_typed_column(row, column, "phase_projection")


def _object(roster, row, path, component=None):
    obj, actor = row["object_net_guid"], row["actor_net_guid"]
    if component is None:
        if obj is not None or row["group_path"] != path:
            raise WireError("phase_actor")
    elif not obj or obj & 1 or obj == actor or roster.registry.get(obj) != (component, actor):
        raise WireError("phase_component")


def _flag(roster, row, h, crc):
    _field(roster, row, h, row["field_name"], crc, "value_bool")
    return small(row, 1, boolean=True)


def _reference(roster, row, point, path):
    group = row["group_path"]
    name, slot, checksum, targets = REFERENCES[group]
    _field(roster, row, slot, name, checksum, "value_i64")
    if group == BIND:
        _object(roster, row, path, "State_ActorTrailTargeting_BountyHunter")
        if path != TRACK:
            raise WireError("trail_owner")
    elif roster.build not in SHIFTED:
        raise WireError("paprika_build")
    elif group == USER:
        _object(roster, row, path, "Comp_ForceProxyManagerUser")
        if path != ABILITY:
            raise WireError("proxy_owner")
    else:
        _object(roster, row, path)
    target = row_reference(row)
    if target & 1 or target in (point.actor, point.component):
        raise WireError("phase_reference")
    if not target:
        return Reference(point, name, target, "null")
    entry = roster.actors.opens.get(target)
    if entry and target not in roster.actors.conflicts and entry["class_path"] in targets:
        life = Lifetime.read(roster.actors, target)
        if roster.actors.at(target, row):
            return Reference(point, name, target, "live", life)
        if life.start_ms >= point.time_ms and life.packet_id >= point.packet_id:
            return Reference(point, name, target, "later", life)
    return Reference(point, name, target, "unknown")


def _trail(roster, row, point, path):
    if (path not in GAME or not point.component or point.component & 1 or point.actor == point.component
            or roster.declared.get(TRAILS, {}).get(3) != ("Trails", 2532514693)):
        raise WireError("trail_source")
    _field(roster, row, 2, "Trails", 452421793, "value_str")
    changes, extra = array_window(row["raw_bits"], row["bit_count"], {3}, canonical=True)
    if changes.elements != len(changes.leaves) or extra and (not changes.capacity or changes.elements):
        raise WireError("trail_window")
    check_delta(row, changes, lambda leaf: ("Trails", exact_ref(leaf.payload, leaf.width)), "phase_projection")
    paths = []
    for leaf in changes.leaves:
        target = exact_ref(leaf.payload, leaf.width)
        if target & 1:
            raise WireError("trail_static")
        opened = roster.actors.at(target, row)
        life = Lifetime.read(roster.actors, target) if opened and opened["class_path"] == TRAIL_PATH else None
        paths.append(Trail(leaf.index, target, life))
    return TrailWindow(point, changes.capacity, tuple(paths))


def _positions(roster, row, point):
    _field(roster, row, 15, PLAYERS, 2706379034, "value_str")
    for h, (prefix, checksum, cpp) in enumerate((
            ("Player_7", 1627709180, "AActor*"), ("PlayerStartLocation_2", 1653133176, "FVector"),
            ("FloorLocation_4", 824292044, "FVector")), 16):
        key, crc = roster.declared.get(ZONE, {}).get(h, ("", None))
        if (crc != checksum or not re.fullmatch(prefix + r"_[A-F0-9]{32}", key)
                or implied_parent(crc, key, cpp) != 2744927690):
            raise WireError("position_declaration")
    reader = ExactBits(row["raw_bits"], row["bit_count"])
    count, targets, cells = reader.packed(), set(), []
    if not 1 <= count <= 5:
        raise WireError("array_count")
    for index in reader.array_indices(count):
        body = reader.member(16)
        guid = body.packed()
        body.finish()
        if not guid or guid & 1 or guid in targets:
            raise WireError("array_reference")
        targets.add(guid)
        vectors = []
        for h in (17, 18):
            stream = reader.member(h)
            vectors.append(struct.unpack("<3d", stream.take_bytes(192)))
            stream.finish()
        start, floor = vectors
        if not finite_vectors(start, floor):
            raise WireError("position_nonfinite")
        if start[:2] != floor[:2] or start[2] < floor[2]:
            raise WireError("floor_geometry")
        if reader.packed():
            raise WireError("element_terminator")
        for handle, value in enumerate((guid, start, floor), 16):
            cells.append((index, handle, roster.declared[ZONE][handle][0], value))
        opened = roster.actors.at(guid, row)
        life = Lifetime.read(roster.actors, guid) if opened and opened["class_path"] in CHARACTER_CLASSES else None
        yield Levitation(point, index, guid, life, start, floor)
    reader.finish()
    check_json(row, lambda: edits_value(count, cells), "phase_projection")


class Reader:
    def __init__(self, roster, *, scope=None):
        self.roster, self.scope = roster, scope
        self.version = roster.build.removeprefix(RELEASE_PREFIX)
        self.readings, self.references, self.levitations, self.trail_windows = [], [], [], []
        self.refused, self.clocks = [], {}
        self.states, self.owners, self.trails = defaultdict(list), defaultdict(list), defaultdict(list)

    def observe(self, i, row):
        path, key = row["group_path"], row["field_name"]
        if key == "Owner" and path not in (SCREEN, CLOUD, GRENADE):
            return
        actors = self.roster.actors
        if key == "CurrentState" and actors.opens.get(row["actor_net_guid"], {}).get("class_path") not in (SCREEN_ITEM, CLOUD_ITEM):
            return
        require_field_keys(i, row)
        point = Position.read(i, row)
        opened = actors.on_channel(row)
        receiver = opened and opened["class_path"]
        if (key in (COMPONENT_FLAG, "BeginBuildingWall") and receiver != SCREEN
                or key == "200" and path not in SMOKES
                or key == "Projectile" and (path not in REFERENCES or REFERENCES[path][0] != key)
                or key == "CurrentState" and self.roster.registry.get(point.component, (None,))[0] != "EquippableStateMachine"):
            return
        try:
            if (not receiver or not point.actor or point.actor & 1 or not field_scope(row, self.scope)
                    or not same_coordinates(row, row)):
                raise WireError("phase_lifetime")
            route = point.actor, point.component
            if route in self.clocks and not before(self.clocks[route], point):
                raise WireError("phase_order")
            self.clocks[route] = point
            value = self._decode(point, row, receiver)
            if value is not None:
                self.readings.append(Reading(point, "SmokeState" if key == "200" else key, value))
        except InputError as exc:
            self.refused.append(Refusal(point, key, str(exc)))
            if key == "Owner":
                self.owners[point.actor].append((point, None))
            elif key == "CurrentState":
                self.states[point.actor, point.time_ms].append((point, None))

    def _decode(self, point, row, receiver):
        r = self.roster
        path, key = row["group_path"], row["field_name"]
        if key in ("CurrentFuel", DRAINING):
            return fuel_write(row, r, scope=self.scope)
        if key == "200":
            if (self.version not in ("13.10", "13.11", "china-13.11") or receiver != path or point.component is not None
                    or row["handle"] != 15 or row["compatible_checksum"] != 2250887200
                    or r.declared.get(path, {}).get(15) != ("200", 2250887200)):
                raise WireError("smoke_state_identity")
            check_typed_column(row, "value_i64", "smoke_state_projection")
            if small(row, 3) != 1:
                raise WireError("smoke_state_code")
            return 1
        if key == "Owner":
            _object(r, row, receiver)
            owner = actor_ref(row, r.declared)
            self.owners[point.actor].append((point, owner))
            return owner
        if key == "CurrentState":
            _object(r, row, receiver, "EquippableStateMachine")
            _field(r, row, 2, key, 4056670932, "value_i64")
            if path != MACHINE:
                raise WireError("phase_machine")
            state = row_reference(row)
            label, parent = r.registry.get(state, (None, None))
            if state and (state & 1 or parent != point.actor or not label):
                raise WireError("phase_state")
            if state and label in PRIMARY.values():
                self.states[point.actor, point.time_ms].append((point, label))
                return label
            return None
        if (receiver, key) in COMMANDS:
            h, crc = COMMANDS[receiver, key]
            if (path != receiver + CACHE or r.declared.get(path, {}).get(h) != (key, crc)
                    or row["handle"] != h or point.component is not None or row["compatible_checksum"] is not None
                    or row["bit_count"] != 0 or row["raw_bits"] not in (b"", None)):
                raise WireError("phase_command")
            check_typed_column(row, None, "phase_projection")
            return True
        if path == CONCUSSABLE and key == "ConcussLevel":
            _object(r, row, receiver, "Comp_Actor_Concussable")
            _field(r, row, 4, key, 1438182650, "value_f64")
            return scalar(row, "d")
        if path == ACTIVATABLE and key == COMPONENT_FLAG:
            _object(r, row, receiver, "ActivatableActorComponent")
            return _flag(r, row, 2, 1939830999)
        if path == TRAILS and key == "Trails":
            window = _trail(r, row, point, receiver)
            self.trails[point.component].append(point)
            self.trail_windows.append(window)
            return window.size
        if path in REFERENCES:
            self.references.append(_reference(r, row, point, receiver))
            return None
        _object(r, row, receiver)
        if path == SCREEN and key == WALL_FLAG:
            return _flag(r, row, 22, 1405358241)
        if path in WIRES and key == "Deployed":
            if (WIRES[path] == "E") != self.version.startswith(("11.", "12.")):
                raise WireError("tripwire_build")
            return _flag(r, row, 17, 3902815170)
        if path == BOT and self.version in BOT_HANDLE:
            slot = BOT_HANDLE[self.version]
            if key == BURROW:
                return _flag(r, row, slot, 2671071791)
            if key == "IsArmed":
                return _flag(r, row, slot + 1, 3166326863)
        if path in (ABILITY, ZONE):
            if r.build not in SHIFTED:
                raise WireError("unvalidated_build")
            if path == ABILITY and key in ("ProjectileThrown", "ProjectileStopped"):
                return _flag(r, row, *((61, 1709054407) if key == "ProjectileThrown" else (60, 3683495701)))
            if self.scope is not None:
                raise WireError("unvalidated_snapshot")
            if path == ZONE and key == PLAYERS:
                entries = tuple(_positions(r, row, point))
                self.levitations.extend(entries)
                return len(entries)
            raise WireError("actor_field")
        raise WireError("phase_route")

    def primary(self, point, enabled, *classes):
        actor = point.actor
        for path in classes:
            actor = next((v for p, v in reversed(self.owners[actor]) if before(p, point)), None)
            found = self.roster.actors.at(actor, point.clock())
            if not found or found["class_path"] != path:
                return None
        states = self.states[actor, point.time_ms]
        return states[0][0] if len(states) == 1 and states[0][1] == PRIMARY[enabled] else None

    def bind(self, ref):
        if ref.role != "TrailManager" or ref.status != "unknown":
            return ref
        writes = self.trails.get(ref.reference, ())
        if len({p.actor for p in writes}) == 1 and self.roster.actors.at(writes[0].actor, ref.at.clock()):
            earlier = next((p for p in reversed(writes) if before(p, ref.at)), None)
            if earlier:
                return ref._replace(status="prior", trail_write=earlier)
            if before(ref.at, writes[0]):
                return ref._replace(status="later", trail_write=writes[0])
        return ref
