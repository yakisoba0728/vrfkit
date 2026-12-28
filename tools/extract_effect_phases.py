"""Opt-in active-state, recipient and ability component evidence.

Use build(export) on a vrfkit export. Its returned histories are separate
main-stream observations in physical row order. A timer, command or actor
close never supplies a missing replicated transition. No implicit visibility,
trigger, hit, cast or player-credit inference is made.
"""
from __future__ import annotations

from collections import Counter, defaultdict
from contextlib import closing
from dataclasses import dataclass, replace
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES
from ability_lineage import Lifetime, Position
import ability_resources as resources
from atomic_io import load_manifest
import blind_manager
import combat_stream
import continuous_effects as fx
from continuous_values import scalar, small
from effect_links import actor_ref
from effect_sources import groups
import effect_snapshots
import extract_gameplay_effects as gas
from export_scan import character_asset
from inventory_slots import BUILDS, row_reference
import levitation
from reload_evidence import MACHINE, STATE_MACHINE
import recovered_rpcs
from replication_schema import Declarations
import rpc_signatures as sig
import smoke_fields
from team_state import GAME
from wire_bits import (FIELDS, InputError, WireError, array_window, check_typed_column, exact_ref,
                       field_scope, iter_selected, read_parquet, require_field_keys, same_coordinates, text_mask)


@dataclass(frozen=True, slots=True)
class Change:
    lifetime: int
    at: Position
    source: int | None
    causer: int | None
    associated: int | None
    extra_word: int | None
    start_server_world_time: float
    duration: float
    period: float
    stack_count: int


@dataclass(frozen=True, slots=True)
class Effect:
    actor: int
    component: int
    replication_id: int
    definition: int
    definition_path: str | None
    first: Position
    last: Position
    observations: int
    start_time_changes: int
    end_reason: str
    # A key gap, definition conflict or invalid update supplies no deletion.
    deletion: Position | None
    interruption: Position | None = None


@dataclass(frozen=True, slots=True)
class Effects:
    lifetimes: tuple[Effect, ...]
    changes: tuple[Change, ...]
    refused: tuple[tuple[int, str], ...]

    def for_recipient(self, actor: int):
        return ((i, e) for i, e in enumerate(self.lifetimes) if e.actor == actor)

    def deletions(self):
        return ((i, e.deletion) for i, e in enumerate(self.lifetimes) if e.deletion is not None)

    def latest_before(self, recipient: int, row: int):
        """Last prior change per uninterrupted generation, newest first.

        Return (change index, change) pairs. Replicated duration alone
        supplies no end, and a definition change never carries state.
        """
        seen = set()
        for i in range(len(self.changes) - 1, -1, -1):
            change = self.changes[i]
            if change.at.row >= row or change.at.actor != recipient or change.lifetime in seen:
                continue
            seen.add(change.lifetime)
            life = self.lifetimes[change.lifetime]
            boundary = life.deletion or life.interruption
            if life.end_reason == "stream_end" or boundary is not None and boundary.row >= row:
                yield i, change


class _Effects(gas.Histories):
    """Use the existing FastArray key and generation fold without intermediate JSON."""

    def __init__(self):
        super().__init__(Counter(), None)
        self.lifetimes, self.changes, self.refused = [], [], []

    def close(self, item, reason, record=None):
        delete = Position.read(record["physical_row_ordinal"], record["identity"]) if record else None
        self.lifetimes[item["index"]] = Effect(
            item["actor_net_guid"], item["object_net_guid"], item["replication_id"],
            item["definition_net_guid"], item["definition_path"],
            item["first"], item["last"], item["observations"], item["start_time_changes"],
            reason, delete, self.current if reason not in ("deleted", "stream_end") else None)

    def update(self, record):
        self.current = Position.read(record["physical_row_ordinal"], record["identity"])
        super().update(record)
        ordinal, delta = record["physical_row_ordinal"], record["delta"]
        if delta is None:
            self.refused.append((ordinal, record["status"]))
            return
        at = self.current
        active = self.open[at.actor, at.component]
        for change in delta["changed_items"]:
            item = active[change["replication_id"]]
            if "index" not in item:
                item.update(index=len(self.lifetimes), first=at)
                self.lifetimes.append(None)
            item["last"] = at
            c = change["context"]
            self.changes.append(Change(item["index"], at, c["source_net_guid"], c["causer_net_guid"],
                                       c["associated_net_guid"], c["extra_word"],
                                       change["start_server_world_time"], change["duration"],
                                       change["period"], change["stack_count"]))

    def result(self):
        self.finish()
        return Effects(tuple(self.lifetimes), tuple(self.changes), tuple(self.refused))


def effect_changes(export: Path | str, *, roster=None) -> Effects:
    """Preserve every changed context and true deletion on its own recipient generation.

    The existing decoder checks the ClassNetCache slot count against the
    checkpoint declaration tables. No saved update enters the main fold.
    """
    export = Path(export)
    manifest = load_manifest(export)
    roster = roster if roster is not None else combat_stream.roster(export, manifest)
    schema = gas.schemas(export, manifest)[0].get(None)
    actors = {k: op["class_path"] for k, op in roster.actors.opens.items() if k not in roster.actors.conflicts}
    result = _Effects()
    with closing(gas.selected_rows(export, "fields")) as rows:
        for i, row in rows:
            result.update(gas.observation(row, i, "fields", roster.build, schema, roster.registry, actors))
    return result.result()


SCREEN = character_asset("Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager")
CLOUD = character_asset("Pandemic/S0/Ability_4/GameObject_Pandemic_4_SmokeZone")
GRENADE = character_asset("Pandemic/S0/Ability_4/Projectile_Pandemic_4_SmokeGrenade")
SCREEN_ITEM = character_asset("Pandemic/S0/Ability_E/Ability_Pandemic_E_SmokeScreen")
CLOUD_ITEM = character_asset("Pandemic/S0/Ability_4/Ability_Pandemic_4_SmokeGrenade")
ACTIVATABLE = character_asset("States/ActivatableActorComponent")
CONCUSSABLE = character_asset("Components/Comp_Actor_Concussable")
BOT = character_asset("Killjoy/S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot")
WIRES = {character_asset(f"Gumshoe/S0/Ability_{slot}/GameObject_Gumshoe_{slot}_TripWire{suffix}"): slot
         for slot in ("E", "4") for suffix in ("", "_SecondWire")}
BIND = character_asset("BountyHunter/S0/Ability_4/State_ActorTrailTargeting_BountyHunter")
TRACK = character_asset("BountyHunter/S0/Ability_4/Ability_BountyHunter_4_WolfHoundBendable")
TRAIL_PATH = character_asset("BountyHunter/S0/Global/Trails/Path_BountyHunter_Trail")
TRAILS = character_asset("BountyHunter/S0/Global/Trails/Comp_GameState_BountyHunter_TrailManager")
USER = character_asset("Paprika/S0/Ability_X/Comp_ForceProxyManagerUser")
PULL = character_asset("Paprika/S0/Ability_4/Ability_Paprika_4_PullBlast")
PULL_TARGET = character_asset("Paprika/S0/Ability_4/GameObject_Paprika_4_PullBlast")
REDIRECT = character_asset("Paprika/S0/Ability_E/Ability_Paprika_E_RedirectPull")
FLASH = character_asset("Paprika/S0/Ability_Q/Ability_Paprika_Q_RedirectFlash")
REDIRECTS = {
    source: tuple(character_asset(f"Paprika/S0/Ability_{slot}/Projectile_Paprika_{slot}_Redirect{kind}{suffix}")
                  for suffix in ("", "_Underhand"))
    for source, slot, kind in ((REDIRECT, "E", "Pull"), (FLASH, "Q", "Flash"))
}
FADES = {character_asset(p): h for p, h in (
    ("Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large", 0),
    ("Phoenix/S0/Ability_4/Production/NewMolotov/Patch_Phoenix_MolotovFire", 0),
    ("AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch", 1),
    ("Sarge/S0/Ability_Molotov/Patch_Sarge_Q_Molotov_Production", 0),
    ("Pandemic/S0/Ability_Q/Patch_Pandemic_AcidMolotov_NewMolotov", 0),
    ("Cable/S0/Ability_4/Patch_Cable_4_NetToss", 0),
    ("Nox/S0/Ability_4/Patch_Nox_BarbedWire", 1),
    ("Cable/S0/Ability_4/Patch_NetToss", 0),
)}
SLOW = character_asset("Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production")
COMMANDS = {(g, "BeginFadeOut"): (h, 547761716) for g, h in FADES.items()} | {
    (SLOW, "MulticastBeginDissipate"): (1, 1395107725),
    (SCREEN, "BeginBuildingWall"): (0, 3345657838),
    (CLOUD, "Multicast Destroy Smoke"): (0, 4019404296),
}
PRIMARY_STATES = {True: "TimedState_DelayBeforeFuelDrain", False: "DeactivateCooldown"}
REFERENCE = {
    USER: ("ProxyManager", 2, 570240597, (levitation.MANAGER,)),
    PULL: ("Spawned Blast", 60, 1702104533, (PULL_TARGET,)),
    BIND: ("TrailManager", 2, 1902105441, ()),
    **{p: ("Projectile", 60, 1148466504, paths) for p, paths in REDIRECTS.items()},
}


class Refusal(NamedTuple):
    first: Position
    role: str
    reason: str


class Reading(NamedTuple):
    """One write. A literal zero, negative intensity or false flag is evidence."""
    at: Position
    role: str
    value: bool | int | float | str | None


@dataclass(frozen=True, slots=True)
class Reference:
    at: Position
    role: str
    reference: int
    # "later" records a target which cannot be used as a prior witness.
    status: str
    target: Lifetime | None = None
    # TrailManager points to a component, never directly to its actor.
    trail_write: Position | None = None


class Trail(NamedTuple):
    """An observed manager write. The path alone cannot identify a character."""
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


class Fuel(NamedTuple):
    amount: Reading | None
    draining: Reading | None


class Stop(NamedTuple):
    at: Position
    movement_time: float | None
    code: int | None


class Loop(NamedTuple):
    """An independent EffectManager command or initial ServerActiveEffects item."""
    anchor: Position
    effect_id: int
    asset: str
    initial: bool
    stop: Position | None
    # Separate the initial replicated clock from a play's movement clock.
    start_time_stamp: float | None
    play_movement_time: float | None
    stop_movement_time: float | None
    context_actor: int | None
    duration_setting: float | None
    repeated_stops: tuple[Stop, ...]


@dataclass(frozen=True, slots=True)
class Transition:
    at: Position
    role: str
    on: bool
    component: Position | None = None
    primary: Position | None = None
    loop: Loop | None = None

    @property
    def known_at(self):
        """Last required row, kept separate from the state write itself."""
        return max((p for p in (self.at, self.component, self.primary) if p), key=lambda p: p.row)


@dataclass(frozen=True, slots=True)
class Span:
    lifetime: Lifetime
    role: str
    first: Transition
    end: Transition | None
    initial: bool
    # An end command can be recorded before a censored state closes.
    censored: str | None

    @property
    def duration_ms(self):
        return None if self.end is None else self.end.at.time_ms - self.first.at.time_ms

    @property
    def same_loop(self) -> bool:
        """True only when both edges resolve to the same command record."""
        return self.end is not None and self.first.loop is not None and self.first.loop is self.end.loop


class Trap(NamedTuple):
    """A state write or a transition request. Codes are receiver specific."""
    at: Position
    component: str
    code: int
    transition: bool
    alias: bool
    counterpart: Position | None = None


class Programs(NamedTuple):
    timers: tuple[smoke_fields.Timer, ...]
    settings: tuple[smoke_fields.Setting, ...]
    smokes: tuple[smoke_fields.SmokeProgram, ...]
    traps: tuple[Trap, ...]
    refused: tuple[Refusal, ...]

    def timers_for(self, actor):
        return (v for v in self.timers if v.at.actor == actor)

    def smoke(self, actor):
        return next((v for v in self.smokes if v.lifetime.actor == actor), None)

    def confirmed_traps(self):
        return (v for v in self.traps if v.transition and v.counterpart is not None)


_TIMER_ALIASES = frozenset(name for names in smoke_fields.TIMER_RECEIVERS.values()
                           for name in names if name in sig.TIMERS)
_TIMER_GROUPS = _TIMER_ALIASES | {sig.TIMER + sig.CNC}
_TRAP_GROUPS = sig.TRAPS.keys() | {sig.TRAP, sig.TRAP + sig.CNC}
_PROGRAM_GROUPS = _TIMER_GROUPS | _TRAP_GROUPS
_PROGRAM_MASK = pa.array(sorted(_PROGRAM_GROUPS))
_BARBED = "GameObject_Nox_BarbedWire_C"


def _trap(row, at, path, component, schema):
    cls = path.rsplit(".", 1)[-1]
    group, name, checksum = row["group_path"], row["field_name"], row["compatible_checksum"]
    alias = group in sig.TRAPS
    if path not in ABILITY_CLASSES:
        raise WireError("trap_class")
    if alias:
        codes = sig.TRAP_CODES[group].get(cls)
        if (not codes or component != group or schema.build.removeprefix(sig.PREFIX) not in sig.TRAPS[group]):
            raise WireError("trap_class")
    else:
        if cls != _BARBED or component != "Trap":
            raise WireError("trap_class")
        codes = {2, 4, 5, 6}
    if any(schema.checkpoint_slots.get(g, {size}) != {size} for g, size in sig.TRAP_SLOTS.items()):
        raise WireError("trap_slots")
    schema.require(sig.TRAP, 2, "AuthCurrentState", 419838340)
    h = row["handle"]
    transition = group == sig.TRAP + sig.CNC or alias and name == sig.UNRESOLVED
    if transition and alias:
        _, code = smoke_fields.envelope(row, component, schema)
        if row["bit_count"] != 37:
            raise WireError("trap_width")
    else:
        if transition:
            schema.require(group, 0, "MulticastTransitionToState", 1108685700)
            schema.require(sig.TRANSITION.path, 0, "NewState", 1194457553)
            expected = (0, "MulticastTransitionToState.NewState", 1194457553)
        else:
            expected = (2, None, None) if alias else (2, "AuthCurrentState", 419838340)
        if (h, name, checksum) != expected:
            raise WireError("trap_field")
        recovered_rpcs.check_field(row, None if alias else "value_i64", "trap_projection")
        code = small(row, 3, "value_i64")
    if code not in (codes if transition else range(1, 6)):
        raise WireError("trap_code")
    return Trap(at, component, code, transition, alias)


def _trap_links(traps, refused):
    def key(at):
        return at.actor, at.component, at.time_ms

    blocked = {key(v.first) for v in refused if v.role == "trap"}
    groups = defaultdict(lambda: ([], []))
    for i, event in enumerate(traps):
        groups[key(event.at), event.code][int(event.transition)].append(i)
    output = list(traps)
    for (identity, _), (states, commands) in groups.items():
        if identity in blocked or len(states) != 1 or len(commands) != 1:
            continue
        s, c = states[0], commands[0]
        if _before(traps[c].at, traps[s].at):
            output[c] = traps[c]._replace(counterpart=traps[s].at)
            output[s] = traps[s]._replace(counterpart=traps[c].at)
    return tuple(output)


def _program_schema(export, roster):
    path = export / "checkpoint_export_groups.parquet"
    slots = defaultdict(set)
    if path.is_file():
        groups = read_parquet(path, columns=["group_path", "declared_slots"])
        include = pc.is_in(groups["group_path"], pa.array([*sig.TRAP_SLOTS, sig.TIMER + sig.CNC]))
        for v in groups.filter(include).to_pylist():
            slots[v["group_path"]].add(v["declared_slots"])
    return recovered_rpcs.Schema(roster.build, roster.declared, slots)


class _Programs:
    def __init__(self, schema):
        self.schema = schema
        self.timers, self.traps, self.refused = [], [], []
        self.clocks = {}

    def observe(self, roster, at, row):
        group = row["group_path"]
        trap = group in _TRAP_GROUPS
        if group in sig.TRAPS and row["field_name"] != sig.UNRESOLVED and row["handle"] != 2:
            return
        if group == sig.TRAP and row["handle"] != 2:
            return
        # A bare component can also carry ordinary property updates.
        if group in _TIMER_ALIASES and row["field_name"] != sig.UNRESOLVED and row["handle"] != 0xFFFFFFFF:
            return
        try:
            opened = roster.actors.on_channel(row)
            obj = at.component
            name, outer = roster.registry.get(obj, (None, None))
            if (not opened or not at.actor or at.actor & 1 or not obj or obj & 1 or obj == at.actor
                    or outer != at.actor):
                raise WireError("program_owner")
            key = at.actor, obj
            last = self.clocks.get(key)
            if last and not _before(last, at):
                raise WireError("program_order")
            self.clocks[key] = at
            if trap:
                self.traps.append(_trap(row, at, opened["class_path"], name, self.schema))
            else:
                self.timers.append(smoke_fields.timer(row, at, opened["class_path"], name, self.schema))
        except InputError as e:
            self.refused.append(Refusal(at, "trap" if trap else "timer", str(e)))

    def finish(self, actors):
        invalid = tuple(e.first for e in self.refused if e.role == "timer")
        settings = smoke_fields.settings(self.timers, invalid)
        smokes = tuple(smoke_fields.smoke_programs(actors, settings, invalid))
        return Programs(tuple(self.timers), settings, smokes, _trap_links(self.traps, self.refused),
                        tuple(self.refused))


@dataclass(frozen=True, slots=True)
class History:
    readings: tuple[Reading, ...]
    references: tuple[Reference, ...]
    levitations: tuple[Levitation, ...]
    trail_windows: tuple[TrailWindow, ...]
    transitions: tuple[Transition, ...]
    spans: tuple[Span, ...]
    loops: tuple[Loop, ...]
    refused: tuple[Refusal, ...]
    blinds: blind_manager.Evidence | None
    effects: Effects | None
    programs: Programs | None = None

    def for_actor(self, actor: int):
        return (r for r in self.readings if r.at.actor == actor)

    def intervals(self, role: str):
        return (s for s in self.spans if s.role == role)

    def observed(self, actor: int, row: int):
        """Only uncensored spans with both observed endpoints can prove an interior row."""
        return (s for s in self.spans if s.lifetime.actor == actor and s.end
                and s.first.at.row <= row < s.end.at.row)

    def active_at(self, actor: int, time_ms: int):
        """Complete spans including the first millisecond and excluding the last."""
        return (s for s in self.spans if s.lifetime.actor == actor and s.end
                and s.first.at.time_ms <= time_ms < s.end.at.time_ms)

    def command_stops(self):
        """Same-millisecond subsequent stops of a class-specific continuous effect."""
        by_actor = defaultdict(list)
        for loop in self.loops:
            if loop.stop:
                by_actor[loop.anchor.actor, loop.stop.time_ms].append(loop)
        for r in self.readings:
            if r.role in ("BeginFadeOut", "MulticastBeginDissipate", "Multicast Destroy Smoke"):
                matching = [loop for loop in by_actor[r.at.actor, r.at.time_ms]
                            if _before(loop.anchor, r.at) and _before(r.at, loop.stop)]
                if len(matching) == 1:
                    yield r, matching[0]

    def reading_at(self, actor: int, component: int | None, role: str, row: int) -> Reading | None:
        """Last verified literal through a main row, independent of current lifetime.

        A broken write invalidates only that field. A failed screen transition
        pairing does not invalidate a verified raw WallActivated write.
        """
        def target(p):
            return p.actor == actor and p.component == component and p.row <= row

        reading = next((r for r in reversed(self.readings) if r.role == role and target(r.at)), None)
        if reading is None:
            return None
        key = "200" if role == "SmokeState" else role
        if any(r.role == key and r.reason != "screen_pair" and target(r.first)
               and reading.at.row <= r.first.row for r in self.refused):
            return None
        return reading

    def fuel_at(self, actor: int, component: int, row: int) -> Fuel:
        """A broken write to one field leaves the other independent value intact."""
        return Fuel(self.reading_at(actor, component, "CurrentFuel", row),
                    self.reading_at(actor, component, "IsFuelDraining", row))


_NAMES = pa.array([
    "WallActivated", "IsActivated", "IsBurrowed", "IsArmed", "Deployed", "ConcussLevel",
    "CurrentFuel", "IsFuelDraining", "200", "ProjectileStopped", "ProjectileThrown",
    "Trails", levitation.PLAYERS, *{n for _, n in COMMANDS}, *{s[0] for s in REFERENCE.values()},
])
_OWNERS = pa.array([CLOUD, GRENADE, SCREEN])
_BOT_SLOT = {
    **{b: 60 for b in ("11.06", "11.08", "11.09", "11.10")},
    "12.00": 62,
    **{b: 61 for b in ("12.08", "12.09", "13.01", "13.02", "13.04", "13.05", "13.10", "13.11")},
}


def _selector(roster, with_programs=False):
    viper = pa.array([i for i, a in roster.actors.opens.items() if a["class_path"] in (SCREEN_ITEM, CLOUD_ITEM)],
                     type=pa.uint32())

    def mask(b):
        direct = text_mask(b, "field_name", pc.is_in, _NAMES)
        if with_programs:
            direct = pc.or_kleene(direct, text_mask(b, "group_path", pc.is_in, _PROGRAM_MASK))
        owners = pc.and_kleene(text_mask(b, "field_name", pc.equal, "Owner"),
                               text_mask(b, "group_path", pc.is_in, _OWNERS))
        if len(viper):
            current = pc.and_kleene(pc.is_in(b["actor_net_guid"], viper),
                                    text_mask(b, "field_name", pc.equal, "CurrentState"))
            direct = pc.or_kleene(direct, current)
        return pc.or_kleene(direct, owners)

    return mask


def _object(r, row, cls, label=None):
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    if label is None:
        if obj is not None or row["group_path"] != cls:
            raise WireError("phase_actor")
    elif (not obj or obj & 1 or obj == actor or r.registry.get(obj) != (label, actor)):
        raise WireError("phase_component")


def _field(r, row, slot, name, crc, column):
    if ((row["handle"], row["field_name"], row["compatible_checksum"]) != (slot, name, crc)
            or r.declared.get(row["group_path"], {}).get(slot) != (name, crc)):
        raise WireError("phase_declaration")
    check_typed_column(row, column, "phase_projection")


def _flag(r, row, h, key, crc):
    _field(r, row, h, key, crc, "value_bool")
    return bool(small(row, 1, "value_bool"))


def _reference(r, row, at, cls):
    g = row["group_path"]
    key, h, crc, targets = REFERENCE[g]
    _field(r, row, h, key, crc, "value_i64")
    if g == BIND:
        _object(r, row, cls, "State_ActorTrailTargeting_BountyHunter")
        if cls != TRACK:
            raise WireError("trail_owner")
    else:
        if r.build not in levitation.BUILDS:
            raise WireError("paprika_build")
        if g == USER:
            _object(r, row, cls, "Comp_ForceProxyManagerUser")
            if cls != levitation.ABILITY:
                raise WireError("proxy_owner")
        else:
            _object(r, row, cls)
    ref = row_reference(row)
    if ref & 1 or ref == at.actor or ref == at.component:
        raise WireError("phase_reference")
    if not ref:
        return Reference(at, key, ref, "null")
    if g == BIND:
        return Reference(at, key, ref, "unknown")
    actor = r.actors.opens.get(ref)
    if not actor or ref in r.actors.conflicts or actor["class_path"] not in targets:
        return Reference(at, key, ref, "unknown")
    life = Lifetime.read(r.actors, ref)
    if r.actors.at(ref, row):
        return Reference(at, key, ref, "live", life)
    if life.start_ms >= at.time_ms and life.packet_id >= at.packet_id:
        return Reference(at, key, ref, "later", life)
    return Reference(at, key, ref, "unknown")


def _trails(r, row, at, cls):
    # Dynamic Trails components can be anonymous. Check the actual write on
    # its game-state channel, independently of its later use as a target.
    if (cls not in GAME or not at.component or at.component & 1 or at.component == at.actor
            or r.declared.get(TRAILS, {}).get(3) != ("Trails", 2532514693)):
        raise WireError("trail_source")
    _field(r, row, 2, "Trails", 452421793, None)
    (size, edits, leaves), extra = array_window(row["raw_bits"], row["bit_count"], {3}, canonical=True)
    if edits != len(leaves) or extra and (not size or edits):
        raise WireError("trail_window")
    writes = []
    for index, _, width, raw in leaves:
        ref = exact_ref(raw, width)
        if ref & 1:
            raise WireError("trail_static")
        opened = r.actors.at(ref, row)
        life = Lifetime.read(r.actors, ref) if opened and opened["class_path"] == TRAIL_PATH else None
        writes.append(Trail(index, ref, life))
    return TrailWindow(at, size, tuple(writes))


def _bind_trails(ref, streams, actors):
    if ref.role != "TrailManager" or ref.status != "unknown":
        return ref
    candidates = streams.get(ref.reference, ())
    if len({p.actor for p in candidates}) != 1:
        return ref
    first = candidates[0]
    if not actors.at(first.actor, ref.at.clock()):
        return ref
    prior = next((p for p in reversed(candidates) if _before(p, ref.at)), None)
    if not prior and not _before(ref.at, first):
        return ref
    return replace(ref, status="prior" if prior else "later", trail_write=prior or first)


def _before(a, b):
    return a.row < b.row and a.time_ms <= b.time_ms and a.packet_id <= b.packet_id


class _Reader:
    def __init__(self, roster, *, scope=None):
        self.roster = roster
        self.scope = scope
        self.version = roster.build.removeprefix(smoke_fields.PREFIX)
        self.declarations = Declarations(roster.declared)
        self.readings, self.refused, self.levitations, self.references = [], [], [], []
        self.trails = defaultdict(list)
        self.trail_windows = []
        self.owners = defaultdict(list)
        self.states = defaultdict(list)
        self.clocks = {}

    def observe(self, i, row):
        require_field_keys(i, row)
        at = Position.read(i, row)
        g, n = row["group_path"], row["field_name"]
        r = self.roster
        opened = r.actors.on_channel(row)
        cls = opened and opened["class_path"]
        if (n == "IsActivated" and cls != SCREEN or n == "200" and g not in smoke_fields.OPENING_ZONES
                or n == "Projectile" and g not in REDIRECTS or n == "BeginBuildingWall" and cls != SCREEN):
            return
        if n == "CurrentState" and r.registry.get(at.component, (None,))[0] != STATE_MACHINE:
            return
        try:
            if (not cls or not field_scope(row, self.scope) or not same_coordinates(row, row)
                    or not at.actor or at.actor & 1):
                raise WireError("phase_lifetime")
            last = self.clocks.get((at.actor, at.component))
            if last and not _before(last, at):
                raise WireError("phase_order")
            self.clocks[at.actor, at.component] = at
            value = self._read(row, at, cls, n, g)
            if value is not None:
                self.readings.append(Reading(at, "SmokeState" if n == "200" else n, value))
        except InputError as error:
            if n == "Owner":
                self.owners[at.actor].append((at, None))
            if n == "CurrentState":
                self.states[at.actor, at.time_ms].append((at, None))
            self.refused.append(Refusal(at, n, str(error)))

    def _read(self, row, at, cls, n, g):
        r = self.roster
        if n in ("CurrentFuel", "IsFuelDraining"):
            return resources.fuel_write(row, r, scope=self.scope)
        if n == "200":
            return smoke_fields.opening_state(row, r, scope=self.scope)
        if n == "Owner":
            _object(r, row, cls)
            value = actor_ref(row, r.declared)
            self.owners[at.actor].append((at, value))
            return value
        if n == "CurrentState":
            _object(r, row, cls, STATE_MACHINE)
            _field(r, row, 2, n, 4056670932, "value_i64")
            if g != MACHINE:
                raise WireError("phase_machine")
            ref = row_reference(row)
            value, outer = r.registry.get(ref, (None, None))
            if not ref:
                return None
            if not value or ref & 1 or outer != at.actor:
                raise WireError("phase_state")
            if value in PRIMARY_STATES.values():
                self.states[at.actor, at.time_ms].append((at, value))
                return value
            return None
        if (cls, n) in COMMANDS:
            h, crc = COMMANDS[cls, n]
            if (g != cls + fx.SUFFIX or r.declared.get(g, {}).get(h) != (n, crc)
                    or row["compatible_checksum"] is not None or row["handle"] != h
                    or at.component is not None or row["bit_count"] != 0 or row["raw_bits"] not in (None, b"")):
                raise WireError("phase_command")
            check_typed_column(row, None, "phase_projection")
            return True
        if n == "ConcussLevel" and g == CONCUSSABLE:
            _object(r, row, cls, "Comp_Actor_Concussable")
            _field(r, row, 4, n, 1438182650, "value_f64")
            return scalar(row, "<d", "value_f64")
        if n == "IsActivated" and g == ACTIVATABLE:
            _object(r, row, cls, "ActivatableActorComponent")
            return _flag(r, row, 2, n, 1939830999)
        if n == "Trails" and g == TRAILS:
            value = _trails(r, row, at, cls)
            self.trails[at.component].append(at)
            self.trail_windows.append(value)
            return value.size
        if g in REFERENCE:
            self.references.append(_reference(r, row, at, cls))
            return None
        _object(r, row, cls)
        if n == "WallActivated" and g == SCREEN:
            return _flag(r, row, 22, n, 1405358241)
        if n == "Deployed" and g in WIRES:
            if (WIRES[g] == "E") != self.version.startswith(("11.", "12.")):
                raise WireError("tripwire_build")
            return _flag(r, row, 17, n, 3902815170)
        if g == BOT and self.version in _BOT_SLOT:
            h = _BOT_SLOT[self.version]
            if n == "IsBurrowed":
                return _flag(r, row, h, n, 2671071791)
            if n == "IsArmed":
                return _flag(r, row, h+1, n, 3166326863)
        if (self.scope is not None and g == levitation.ABILITY and r.build in levitation.BUILDS
                and n in ("ProjectileThrown", "ProjectileStopped")):
            # These two saved properties have their own one-bit windows.
            # They can both be true without establishing a new cast.
            h, crc = levitation.MEMBERS[g][n]
            return _flag(r, row, h, n, crc)
        if g in (levitation.ABILITY, levitation.ZONE):
            value = levitation.decode(row, r.build, self.declarations)
            if n == levitation.PLAYERS:
                for entry in value:
                    actor = entry["character_net_guid"]
                    live = r.actors.at(actor, row)
                    target = (Lifetime.read(r.actors, actor)
                              if live and live["class_path"] in CHARACTER_CLASSES else None)
                    self.levitations.append(Levitation(at, entry["index"], actor, target,
                                                       tuple(entry["player_start"]), tuple(entry["floor"])))
                return len(value)
            return value
        raise WireError("phase_route")


# Only these exact actor, asset and anchor combinations define a loop.
_STEALTH = "/Game/Characters/Killjoy/S0/Ability_Q/FXC_Killjoy_Q_StealthArmed"
_VENOM = "/Game/Characters/Pandemic/S0/Ability_4/FXC_Pandemic_GRN_Activate_and_Loop"
_LOOPS = {
    BOT: (_STEALTH, False),
    CLOUD: (_VENOM, True),
    character_asset("Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large"):
        ("/Game/Characters/Deadeye/S0/Ability_4/FXC_Deadeye_SlowField_Audio_3P", True),
    character_asset("Phoenix/S0/Ability_4/Production/NewMolotov/Patch_Phoenix_MolotovFire"):
        ("/Game/Characters/Phoenix/S0/Ability_4/Production/NewMolotov/FXC_Phoenix_4_Molotov_Active", True),
    character_asset("Sarge/S0/Ability_Molotov/Patch_Sarge_Q_Molotov_Production"):
        ("/Game/Characters/Sarge/S0/Ability_Molotov/FXC_Sarge_Q_Active_Production", True),
    character_asset("AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch"):
        ("/Game/Characters/AggroBot/S0/Ability_4/FXC_Aggrobot_C_PatchActive", False),
    SLOW: ("/Game/Characters/Thorne/S0/Ability_4/FXC_Thorne_4_PlayerMovingInSlowField_Production", False),
}
_ID = ("effect_id", "source_id", "local", "transient", "manager_net_guid", "target_net_guid")


def _loop_mask(actors):
    targets = pa.array(sorted(actors), pa.uint32())
    components = pa.array([fx.BASE, fx.CNC])
    handles = pa.array([0, 2], pa.uint32())

    def mask(b):
        group = text_mask(b, "group_path", pc.is_in, components)
        body = pc.or_kleene(text_mask(b, "field_name", pc.starts_with, effect_snapshots.ROOT),
                           pc.is_in(b["handle"], handles))
        selected = pc.and_kleene(pc.is_in(b["actor_net_guid"], targets), pc.and_kleene(group, body))
        # Index rival starts/stops recording-wide including damaged projections.
        ids = pc.or_kleene(pc.equal(b["compatible_checksum"], fx.ID[0][1]),
                           text_mask(b, "field_name", pc.ends_with, ".EffectID"))
        return pc.or_kleene(selected, ids)
    return mask


def _index(row, starts, stops):
    name, g = row["field_name"] or "", row["group_path"]
    fn = name.partition(".")[0]
    if not name.endswith(".EffectID") and row["compatible_checksum"] != fx.ID[0][1]:
        return
    raw, numbers = row["raw_bits"], {row["value_i64"]}
    if raw is not None and len(raw) == 8:
        numbers.add(int.from_bytes(raw, "little", signed=True))
    numbers.discard(None)
    if (fn in (fx.PLAY, fx.CLIENT) or name.startswith("ServerActiveEffects[")
            or g == fx.CNC and row["handle"] == 0):
        starts.update(numbers)
    if fn == fx.STOP or g == fx.CNC and row["handle"] == 2:
        stops.update(numbers)


def _eligible(actor, event, initial):
    package, expected = _LOOPS[actor]
    if (expected != initial or event["container_package"] != package
            or event["container_path"] != package.rsplit("/", 1)[-1] + "_C"
            or any(event[k] is None for k in _ID)):
        return False
    if initial:
        return True
    t = event["transform"]
    return (not event["local"] and not event["transient"] and not event["wait_on_actor_net_guid"]
            and event["alliance_filter"] == 3 and event["controller_net_guid"] is None
            and t["249"] == t["Translation"] == (0., 0., 0.) and t["Scale3D"] == (1., 1., 1.)
            and not event["vectors"] and event["objects"].keys() == {"FXC.EffectContext"}
            and event["floats"].keys() == ({"FXC.Duration"} if "AggroBot/" in package else set())
            and event["attach_socket"] is None)


def _loop_parameters(event):
    """Read only the tagged values of this verified play or initial item.

    The context reference alone does not identify a player. A duration
    setting does not mark an observed stop.
    """
    return ((event.get("objects") or {}).get("FXC.EffectContext"),
            (event.get("floats") or {}).get("FXC.Duration"))


def _loops(export, roster):
    targets = {actor: op["class_path"] for actor, op in roster.actors.opens.items()
               if op["class_path"] in _LOOPS}
    if not targets:
        return ()
    args = roster.build, roster.declared, roster.registry, roster.actors
    decoder, snapshots = fx.Decoder(*args), effect_snapshots.Decoder(*args)
    starts, stops, anchors, ends = Counter(), Counter(), [], defaultdict(list)
    with closing(iter_selected(export / "fields.parquet", FIELDS, _loop_mask(targets))) as stream:
        for rows in groups(stream, roster.build):
            for _, row in rows:
                _index(row, starts, stops)
            i, first = rows[0]
            cls = targets.get(first["actor_net_guid"])
            if not cls:
                continue
            try:
                if first["group_path"] == fx.BASE and rows[-1][1]["field_name"] == effect_snapshots.ROOT:
                    state = snapshots.decode(rows)
                    for item in state["items"]:
                        full = state | item
                        if _eligible(cls, full, True):
                            anchors.append((Position.read(*rows[-1]), full, True))
                elif first["group_path"] == fx.CNC:
                    event = decoder.decode(rows)
                    at = Position.read(i, first)
                    if event["function"] == fx.STOP:
                        ends[event["effect_id"]].append((at, event))
                    elif event["function"] == fx.PLAY and _eligible(cls, event, False):
                        anchors.append((at, event, False))
            except InputError:
                # Its identity still participates in the ambiguity check.
                continue
    results = []
    for at, event, initial in anchors:
        key = event["effect_id"]
        if starts[key] != 1:
            continue
        stop = clock = None
        repeated = ()
        if key in ends and stops[key] == len(ends[key]):
            accepted = [Stop(p, cmd["movement_time"], cmd["stop_effect_type"]) for p, cmd in ends[key]
                        if _before(at, p) and all(cmd[k] == event[k] for k in _ID)]
            if accepted:
                stop, clock = accepted[0].at, accepted[0].movement_time
                repeated = tuple(accepted[1:])
        results.append(Loop(at, key, event["container_package"], initial, stop,
                            event.get("start_time_stamp"), event.get("movement_time"), clock,
                            *_loop_parameters(event), repeated))
    return tuple(results)


def _primary(reader, at, on, via):
    actor = at.actor
    for expected in via:
        writes = reader.owners[actor]
        pair = next(((p, v) for p, v in reversed(writes) if _before(p, at)), None)
        if not pair or not pair[1]:
            return None
        actor = pair[1]
        opened = reader.roster.actors.at(actor, at.clock())
        if not opened or opened["class_path"] != expected:
            return None
    matches = reader.states[actor, at.time_ms]
    if len(matches) == 1 and matches[0][1] == PRIMARY_STATES[on]:
        return matches[0][0]
    return None


def _transitions(reader, loops):
    components, actors, plays, stops = (defaultdict(list) for _ in range(4))
    result, invalid = [], []
    for loop in loops:
        if loop.asset == _STEALTH:
            plays[loop.anchor.actor, loop.anchor.time_ms].append(loop)
            if loop.stop:
                stops[loop.anchor.actor, loop.stop.time_ms].append(loop)
        elif loop.asset == _VENOM:
            p = loop.anchor
            state = _primary(reader, p, True, (GRENADE, CLOUD_ITEM))
            result.append(Transition(p, "cloud", True, primary=state, loop=loop))
            plays[p.actor, None].append(loop)
    for item in reader.readings:
        if item.role in ("WallActivated", "IsActivated"):
            p = item.at
            table = actors if item.role == "WallActivated" else components
            table[p.actor, p.time_ms, p.packet_id].append(item)
    for item in reader.readings:
        p, role, on = item
        if role == "WallActivated":
            key = p.actor, p.time_ms, p.packet_id
            side = components[key]
            if len(actors[key]) != 1 or len(side) != 1 or side[0].value != on or not _before(p, side[0].at):
                invalid.append(Refusal(p, role, "screen_pair"))
                continue
            state = _primary(reader, p, on, (SCREEN_ITEM,))
            result.append(Transition(p, "screen", on, component=side[0].at, primary=state))
        elif role == "Multicast Destroy Smoke":
            starts = plays[p.actor, None]
            linked = starts[0] if len(starts) == 1 else None
            if not (linked and linked.stop and _before(linked.anchor, p) and _before(p, linked.stop)
                    and linked.stop.time_ms == p.time_ms):
                linked = None
            state = _primary(reader, p, False, (GRENADE, CLOUD_ITEM))
            result.append(Transition(p, "cloud", False, primary=state, loop=linked))
        elif role == "IsBurrowed":
            options = (plays if on else stops)[p.actor, p.time_ms]
            linked = options[0] if len(options) == 1 else None
            if not linked or not _before(linked.anchor if on else linked.stop, p):
                linked = None
            result.append(Transition(p, "burrowed", on, loop=linked))
        elif role == "IsFuelDraining":
            result.append(Transition(p, "draining", on))
    reader.refused.extend(invalid)
    return sorted(result, key=lambda e: e.at.row)


def _spans(transitions, refused, actors):
    invalidates = {"WallActivated": "screen", "IsActivated": "screen", "IsBurrowed": "burrowed",
                   "IsFuelDraining": "draining", "Multicast Destroy Smoke": "cloud"}
    seeds, known, result = {}, set(), []
    actions = [(t.at.row, t.at, t.role, t) for t in transitions]
    actions += [(r.first.row, r.first, invalidates[r.role], None) for r in refused if r.role in invalidates]
    for _, at, role, event in sorted(actions, key=lambda action: action[0]):
        key = at.actor, role, at.component if role == "draining" else None
        if event and event.on:
            if key not in seeds:
                seeds[key] = (event, key not in known)
        elif key in seeds:
            start, initial = seeds.pop(key)
            reason = None if event else "invalidated"
            if not _before(start.at, at):
                reason = "clock"
            life = Lifetime.read(actors, at.actor)
            result.append(Span(life, role, start, None if reason else event, initial, reason))
        if event:
            known.add(key)
        else:
            known.discard(key)
    for event, initial in seeds.values():
        life = Lifetime.read(actors, event.at.actor)
        reason = "closed" if life.closing is not None else "stream_end"
        result.append(Span(life, event.role, event, None, initial, reason))
    return tuple(sorted(result, key=lambda s: s.first.at.row))


def build(export: Path | str, *, with_blinds=True, with_effects=True, with_programs=True) -> History:
    """Read main evidence in order. Recipient folds can be selected independently."""
    export = Path(export)
    roster = combat_stream.roster(export)
    if roster.build not in BUILDS:
        raise WireError("phase_build")
    reader = _Reader(roster)
    programs = _Programs(_program_schema(export, roster)) if with_programs else None
    with closing(iter_selected(export / "fields.parquet", FIELDS, _selector(roster, with_programs))) as source:
        for i, row in source:
            if programs and row["group_path"] in _PROGRAM_GROUPS:
                require_field_keys(i, row)
                programs.observe(roster, Position.read(i, row), row)
            else:
                reader.observe(i, row)
    refs = tuple(_bind_trails(v, reader.trails, roster.actors) for v in reader.references)
    loops = _loops(export, roster)
    transitions = _transitions(reader, loops)
    spans = _spans(transitions, reader.refused, roster.actors)
    return History(tuple(reader.readings), refs, tuple(reader.levitations), tuple(reader.trail_windows),
                   tuple(transitions), spans,
                   loops, tuple(sorted(reader.refused, key=lambda r: r.first.row)),
                   blind_manager.evidence(export, roster=roster) if with_blinds else None,
                   effect_changes(export, roster=roster) if with_effects else None,
                   programs.finish(roster.actors) if programs else None)
