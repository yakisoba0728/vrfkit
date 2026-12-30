"""Checked activation edges, censored intervals, and optional independent recipient folds."""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass
from operator import attrgetter
from pathlib import Path
from typing import NamedTuple

from ..parquet import Export, continuous_effects as effects, effect_signals as fields
from ..parquet.effect_signals import Levitation, Reading, Reference, Refusal, TrailWindow, before
from ..parquet.gameplay_effects import CHANGE_NAMES, Change, Effect, Effects, effect_changes
from ..parquet.inventory_slots import BUILDS
from ..parquet.movement_evidence import Lifetime, Position
from ..parquet.reader import FieldScan
from ..parquet.roster import Roster
from ..wire import WireError

INVALIDATES = {fields.WALL_FLAG: "screen", fields.COMPONENT_FLAG: "screen", fields.BURROW: "burrowed",
               fields.DESTROY: "cloud", fields.DRAINING: "draining"}


class Fuel(NamedTuple):
    amount: Reading | None
    draining: Reading | None


@dataclass(frozen=True, slots=True)
class Transition:
    at: Position
    role: str
    on: bool
    component: Position | None = None
    primary: Position | None = None
    loop: effects.Loop | None = None

    @property
    def known_at(self):
        return max((p for p in (self.at, self.component, self.primary) if p), key=attrgetter("row"))


@dataclass(frozen=True, slots=True)
class Span:
    lifetime: Lifetime
    role: str
    first: Transition
    end: Transition | None
    initial: bool
    censored: str | None

    @property
    def duration_ms(self):
        return self.end.at.time_ms - self.first.at.time_ms if self.end else None

    @property
    def same_loop(self):
        return self.end is not None and self.first.loop is not None and self.end.loop is self.first.loop


@dataclass(frozen=True, slots=True)
class History:
    readings: tuple[Reading, ...]
    references: tuple[Reference, ...]
    levitations: tuple[Levitation, ...]
    trail_windows: tuple[TrailWindow, ...]
    transitions: tuple[Transition, ...]
    spans: tuple[Span, ...]
    loops: tuple[effects.Loop, ...]
    refused: tuple[Refusal, ...]
    blinds: object | None
    effects: Effects | None
    programs: object | None

    def for_actor(self, actor):
        return (entry for entry in self.readings if entry.at.actor == actor)

    def intervals(self, role):
        return (span for span in self.spans if span.role == role)

    def observed(self, actor, row):
        return (s for s in self.spans if s.end and s.lifetime.actor == actor and s.first.at.row <= row < s.end.at.row)

    def active_at(self, actor, time_ms):
        return (s for s in self.spans if s.end and s.lifetime.actor == actor
                and s.first.at.time_ms <= time_ms < s.end.at.time_ms)

    def command_stops(self):
        stops = defaultdict(list)
        for loop in self.loops:
            if loop.stop:
                stops[loop.anchor.actor, loop.stop.time_ms].append(loop)
        for entry in self.readings:
            if entry.role in ("BeginFadeOut", "MulticastBeginDissipate", fields.DESTROY):
                candidates = [loop for loop in stops[entry.at.actor, entry.at.time_ms]
                              if before(loop.anchor, entry.at) and before(entry.at, loop.stop)]
                if len(candidates) == 1:
                    yield entry, candidates[0]

    def reading_at(self, actor, component, role, row):
        def within(p):
            return p.actor == actor and p.component == component and p.row <= row

        entry = next((v for v in reversed(self.readings) if v.role == role and within(v.at)), None)
        if entry:
            key = "200" if role == "SmokeState" else role
            if not any(r.role == key and r.reason != "screen_pair" and within(r.first) and r.first.row >= entry.at.row
                       for r in self.refused):
                return entry
        return None

    def fuel_at(self, actor, component, row):
        return Fuel(*(self.reading_at(actor, component, label, row) for label in ("CurrentFuel", fields.DRAINING)))


def _one(items):
    return items[0] if len(items) == 1 else None


def _edges(reader, loops):
    screens, components = defaultdict(list), defaultdict(list)
    clouds, bots = defaultdict(list), defaultdict(list)
    result = []
    for loop in loops:
        at = loop.anchor
        if loop.asset == effects.VENOM:
            clouds[at.actor].append(loop)
            primary = reader.primary(at, True, fields.GRENADE, fields.CLOUD_ITEM)
            result.append(Transition(at, "cloud", True, primary=primary, loop=loop))
        elif loop.asset == effects.STEALTH:
            bots[at.actor, at.time_ms, True].append(loop)
            if loop.stop:
                bots[at.actor, loop.stop.time_ms, False].append(loop)
    for entry in reader.readings:
        point, key, _ = entry
        if key in (fields.WALL_FLAG, fields.COMPONENT_FLAG):
            out = components if key == fields.COMPONENT_FLAG else screens
            out[point.actor, point.time_ms, point.packet_id].append(entry)
    for point, key, on in reader.readings:
        if key == fields.WALL_FLAG:
            signature = point.actor, point.time_ms, point.packet_id
            pair = _one(components[signature])
            if len(screens[signature]) != 1 or not pair or pair.value != on or not before(point, pair.at):
                reader.refused.append(Refusal(point, key, "screen_pair"))
            else:
                result.append(Transition(point, "screen", on, pair.at, reader.primary(point, on, fields.SCREEN_ITEM)))
        elif key == fields.BURROW:
            loop = _one(bots[point.actor, point.time_ms, on])
            if loop and not before(loop.anchor if on else loop.stop, point):
                loop = None
            result.append(Transition(point, "burrowed", on, loop=loop))
        elif key == fields.DESTROY:
            loop = _one(clouds[point.actor])
            if loop and (not loop.stop or not before(loop.anchor, point) or not before(point, loop.stop)
                         or loop.stop.time_ms != point.time_ms):
                loop = None
            primary = reader.primary(point, False, fields.GRENADE, fields.CLOUD_ITEM)
            result.append(Transition(point, "cloud", False, primary=primary, loop=loop))
        elif key == fields.DRAINING:
            result.append(Transition(point, "draining", on))
    return tuple(sorted(result, key=attrgetter("at.row")))


def _spans(actors, transitions, refused):
    steps = [(edge.at, edge.role, edge) for edge in transitions]
    steps.extend((r.first, INVALIDATES[r.role], None) for r in refused if r.role in INVALIDATES)
    active, observed, spans = {}, set(), []
    for point, role, edge in sorted(steps, key=lambda v: v[0].row):
        key = point.actor, role, point.component if role == "draining" else None
        if edge and edge.on:
            active.setdefault(key, (edge, key not in observed))
        elif key in active:
            first, initial = active.pop(key)
            refused_at = "invalidated" if edge is None else None
            if not before(first.at, point):
                refused_at = "clock"
            spans.append(Span(Lifetime.read(actors, point.actor), role, first, None if refused_at else edge, initial, refused_at))
        if edge:
            observed.add(key)
        else:
            observed.discard(key)
    for first, initial in active.values():
        life = Lifetime.read(actors, first.at.actor)
        spans.append(Span(life, first.role, first, None, initial, "stream_end" if life.closing is None else "closed"))
    return tuple(sorted(spans, key=attrgetter("first.at.row")))


def build(root: Path, *, with_blinds=True, with_effects=True, with_programs=True) -> History:
    source = Export.open(root)
    roster = Roster.read(source)
    if roster.build not in BUILDS:
        raise WireError("phase_build")
    scan = FieldScan(source)
    targets, commands = effects.select(scan, roster)
    if with_blinds:
        from . import blinds as recipients
        blind_rows = recipients.select(scan)
    if with_effects:
        changes = scan.defer(CHANGE_NAMES)
    if with_programs:
        from ..parquet import effect_programs
        program_rows = effect_programs.select(scan)
    reader = fields.Reader(roster)
    for index, row in scan.fields(fields.NAMES | {"Owner", "CurrentState"}):
        reader.observe(index, row)
    loops = effects.loops(roster, targets, commands)
    transitions = _edges(reader, loops)
    spans = _spans(roster.actors, transitions, reader.refused)
    blinds = recipients.evidence(source, roster=roster, selected=blind_rows) if with_blinds else None
    variants = effect_changes(source, roster=roster, rows=changes) if with_effects else None
    programs = effect_programs.read(source, roster, program_rows) if with_programs else None
    return History(tuple(reader.readings), tuple(map(reader.bind, reader.references)), tuple(reader.levitations),
                   tuple(reader.trail_windows), transitions, spans, loops,
                   tuple(sorted(reader.refused, key=attrgetter("first.row"))), blinds, variants, programs)
