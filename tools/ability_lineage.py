"""Opt-in, ordered ability source evidence on the main field stream.

An instigator path identifies a role at its first live witness. It is never
a claim of cast, input, kill credit or control throughout an actor lifetime.
The ordinary lifecycle and its strict possession view remain independent.
"""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass, replace
from pathlib import Path
from types import SimpleNamespace
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES, ability_segment
from atomic_io import load_manifest
import combat_stream
from controlled_pawns import PAWNS, Possession
from effect_links import actor_ref
from hold_interactions import SPAWN, state_routes
from inventory_slots import BUILDS, row_reference
import levitation
from player_identity import PLAYER_STATE_GROUPS, manifest_subjects, player_bodies
from team_state import GAME
from wire_bits import (FIELDS, InputError, WireError, array_window, check_typed_column, iter_selected,
                       require_field_clock, same_coordinates, text_mask)

OWNER, INSTIGATOR, STATE = "Owner", "Instigator", "PlayerState"
NESTED = PAWNS.keys() | {
    "/Game/Characters/Guide/S0/Ability_X/Pawn_Guide_X_Pack.Pawn_Guide_X_Pack_C",
    "/Game/Characters/Killjoy/S0/Ability_E/Pawn_Killjoy_E_Turret.Pawn_Killjoy_E_Turret_C",
    "/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2.Pawn_Stealth_4_Decoy_V2_C",
}
SEQUOIA = "/Game/Characters/Sequoia/S0/Ability_X/"
ARENA = SEQUOIA + "Actor_Sequoia_X_StandardArena.Actor_Sequoia_X_StandardArena_C"
SPACE, SPACE_FIELD = "/Script/ShooterGame.PlayspaceComponent", "AuthPlayspaces"
ASSIGNED = "AssignedPlayspace"


class Position(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    channel: int
    actor: int
    component: int | None = None

    @classmethod
    def read(cls, i, row):
        return cls(i, row["time_ms"], row["packet_id"], row["channel_index"],
                   row["actor_net_guid"], row["object_net_guid"])

    def clock(self):
        return {"time_ms": self.time_ms, "packet_id": self.packet_id}


class Lifetime(NamedTuple):
    actor: int
    opening: int
    path: str
    start_ms: int
    packet_id: int
    channel: int
    closing: int | None
    end_ms: int | None
    end_packet: int | None

    @classmethod
    def read(cls, actors, actor):
        op, end = actors.opens[actor], actors.closes.get(actor)
        return cls(actor, op["physical_row_ordinal"], op["class_path"], op["time_ms"],
                   op["packet_id"], op["channel_index"], end and end["physical_row_ordinal"],
                   end and end["time_ms"], end and end["packet_id"])

    def includes(self, at):
        return (self.start_ms <= at.time_ms and self.packet_id <= at.packet_id
                and (self.end_ms is None or at.time_ms <= self.end_ms and at.packet_id <= self.end_packet))


class Write(NamedTuple):
    at: Position
    role: str
    # None is an invalidation. Zero is an explicit clear.
    value: int | None


class Body(NamedTuple):
    actor: int
    state: int
    state_row: int
    spawn_row: int

    @classmethod
    def read(cls, link):
        return cls(link["character_net_guid"], link["player_state_net_guid"],
                   link["player_state_row_ordinal"], link["spawned_row_ordinal"])


class Branch(NamedTuple):
    steps: tuple[Write, ...]
    body: Body

    @property
    def route(self):
        return "".join("I" if w.role == INSTIGATOR else "O" for w in self.steps)


class Control(NamedTuple):
    at: Position
    pawn: int
    shared_owner: int
    state_row: int
    instigator_row: int
    pawn_owner_row: int
    body_owner_row: int
    state_owner_row: int


@dataclass(frozen=True, slots=True)
class Observation:
    at: Position
    primary: Branch
    # A direct owner can point to a different reciprocal body.
    owner: Branch | None
    corroboration: tuple[Branch, ...]
    possession: Control | None = None
    # A replacement, clear or invalidation is a cut, never a presumed expiry.
    changed_at: Position | None = None

    @property
    def split(self):
        return self.owner is not None and self.owner.body.state != self.primary.body.state

    @property
    def deferred(self):
        return self.at.row > self.primary.steps[0].at.row

    @property
    def player(self):
        return None if self.split else self.primary.body.state


class Pair(NamedTuple):
    owner: Write
    instigator: Write


class Infrastructure(NamedTuple):
    kind: str
    at: Position
    parent: int
    # Pool list or AssignedPlayspace plus AuthPlayspaces positions.
    witnesses: tuple[Position, ...]
    members: tuple[int, ...]


@dataclass(frozen=True, slots=True)
class Record:
    lifetime: Lifetime
    references: tuple[Write, ...]
    ordinary_body: int | None
    observations: tuple[Observation, ...]
    pairs: tuple[Pair, ...]
    infrastructure: Infrastructure | None
    refusal: str | None

    @property
    def first(self):
        return self.observations[0] if self.observations else None

    @property
    def player(self):
        """Withhold a scalar for a split, an unsupported replacement or conflicting states."""
        if self.refusal or not self.observations or any(o.split for o in self.observations):
            return None
        states = {o.primary.body.state for o in self.observations}
        return next(iter(states)) if len(states) == 1 else None

    @property
    def first_control(self):
        """First live control of the same instigator path, even after an Owner change."""
        first = prev = self.first
        for o in self.observations:
            if o.primary != first.primary or o is not first and prev.changed_at != o.at:
                break
            if o.possession:
                return o.possession
            prev = o
        return None

    @property
    def delayed_confirmation(self):
        """Require a complete original path at child I before confirming that path later."""
        p = self.first_control
        if p and not self.first.deferred and p.at.row > self.first.at.row:
            return p
        return None

    @property
    def existing(self):
        """Strict direct/controlled proof at the first positive I under the stable-role policy."""
        first = self.first
        if not first or first.split or first.deferred or self.refusal:
            return False
        if any(len({w.value for w in self.references if w.role == k and w.value}) > 1
               for k in (OWNER, INSTIGATOR)):
            return False
        if self.ordinary_body and first.primary.body.actor != self.ordinary_body:
            return False
        return (len(first.primary.steps) == 1 or first.possession is not None
                and first.possession.at.row == first.at.row)

    @property
    def role(self):
        if self.infrastructure:
            return "infrastructure"
        if not self.first or self.refusal:
            return "unresolved"
        if any(o.split for o in self.observations):
            return "split"
        if len({w.value for w in self.references if w.role == INSTIGATOR and w.value}) > 1:
            return "replacement"
        if len(self.first.primary.steps) == 1:
            return "direct"
        return "controlled" if self.existing else "nested"


@dataclass(frozen=True, slots=True)
class History:
    records: tuple[Record, ...]
    refused: tuple[int, ...]

    def for_actor(self, actor):
        return next((r for r in self.records if r.lifetime.actor == actor), None)

    def for_player(self, player):
        """Return primary-role observations, retaining a separate owner even on a split."""
        return (o for r in self.records for o in r.observations if o.primary.body.state == player)

    def additional(self):
        return (r for r in self.records if r.ordinary_body is None and r.player and not r.existing)

    def splits(self):
        return (o for r in self.records for o in r.observations if o.split)


def _only(seq):
    it = iter(seq)
    value = next(it, None)
    return value if next(it, None) is None else None


def _mask(batch, spawn):
    names = pa.array([OWNER, INSTIGATOR, STATE, SPAWN, ASSIGNED, levitation.POOL])
    keys = pa.array([11, 13, 14, spawn])
    actor = pc.and_(pc.is_null(batch["object_net_guid"]),
                    pc.or_kleene(pc.is_in(batch["handle"], keys),
                                 text_mask(batch, "field_name", pc.is_in, names)))
    return pc.or_kleene(actor, text_mask(batch, "group_path", pc.equal, SPACE))


def _checked(roster, row, h, name, crc, column):
    if ((row["handle"], row["field_name"], row["compatible_checksum"]) != (h, name, crc)
            or roster.declared.get(row["group_path"], {}).get(h) != (name, crc)
            or not same_coordinates(row, row) or not roster.actors.on_channel(row)):
        raise WireError("ability_declaration")
    check_typed_column(row, column, "ability_column")


def _assigned(roster, row):
    _checked(roster, row, 14, ASSIGNED, 2379229353, "value_i64")
    ref = row_reference(row)
    name, outer = roster.registry.get(ref, (None, None))
    if (not ref & 1 or not outer or not outer & 1 or row["group_path"] != ARENA
            or name not in ("Playspace_Sequoia_X_ArenaPlayspace1_C", "Playspace_Sequoia_X_ArenaPlayspace2_C")
            or roster.registry.get(outer) != (SEQUOIA + name[:-2], None)):
        raise WireError("ability_playspace_class")
    return ref


def _space(roster, row, previous, i):
    _checked(roster, row, 2, SPACE_FIELD, 3019321445, None)
    obj, actor = row["object_net_guid"], row["actor_net_guid"]
    if (not obj or obj & 1 or roster.registry.get(obj) != ("Playspace", actor)
            or roster.declared[SPACE].get(3) != (SPACE_FIELD, 2423962200) or not previous):
        raise WireError("ability_playspace_component")
    (size, edits, leaves), trailer = array_window(row["raw_bits"], row["bit_count"], {3}, canonical=True)
    ordinal, child = previous
    if (trailer or size != 1 or edits != 1 or len(leaves) != 1 or ordinal + 1 != i
            or child["handle"] != 3 or child["compatible_checksum"] is not None
            or not same_coordinates(row, child, same_handle=False) or child["group_path"] != SPACE
            or child["field_name"] != SPACE_FIELD + "[0]." + SPACE_FIELD
            or leaves[0] != (0, 3, child["bit_count"], child["raw_bits"])):
        raise WireError("ability_playspace_child")
    check_typed_column(child, "value_i64", "ability_playspace_column")
    return row_reference(child)


class _World:
    """Array membership can precede the proxy opening. Only link at both witnesses."""

    def __init__(self, roster):
        self.roster = roster
        self.pools = defaultdict(list)
        self.assigned = defaultdict(list)
        self.spaces = defaultdict(list)
        self.previous = None
        self.invalid = set()

    def observe(self, i, row, path):
        group, h, name = row["group_path"], row["handle"], row["field_name"]
        actor = row["actor_net_guid"]
        pos = Position.read(i, row)
        roster = self.roster
        if row["object_net_guid"] is not None and group != SPACE:
            return
        if path == levitation.MANAGER and (h == 14 or name == levitation.POOL):
            if group != path or not roster.actors.on_channel(row):
                raise WireError("ability_proxy_allocator")
            proxies = levitation.decode(row, roster.build, SimpleNamespace(members=roster.declared))
            if self.pools[actor]:
                raise WireError("ability_duplicate_pool")
            self.pools[actor].append((pos, tuple(proxies)))
        elif path == ARENA:
            if group == SPACE:
                if h == 2 or name == SPACE_FIELD:
                    if self.spaces[actor]:
                        raise WireError("ability_duplicate_playspace")
                    self.spaces[actor].append((pos, _space(roster, row, self.previous, i)))
                self.previous = i, row
            elif h == 14 or name == ASSIGNED:
                if self.assigned[actor]:
                    raise WireError("ability_duplicate_assigned")
                self.assigned[actor].append((pos, _assigned(roster, row)))

    def resolve(self, lifetime, references):
        path, actor = lifetime.path, lifetime.actor
        if actor in self.invalid:
            return None
        if path == levitation.MANAGER and not references:
            pool = _only(self.pools.get(actor, ()))
            if pool:
                at, members = pool
                return Infrastructure("manager", at, actor, (at,), members)
        owner = _only(references)
        if not owner or owner.role != OWNER or not owner.value:
            return None
        parent = owner.value
        actors = self.roster.actors
        if path == levitation.PROXY and parent not in self.invalid:
            pool = _only(self.pools.get(parent, ()))
            if pool and actor in pool[1]:
                at = max(pool[0], owner.at)
                if actors.at(actor, at.clock()) and actors.at(parent, at.clock()):
                    return Infrastructure("proxy", at, parent, (pool[0], owner.at), ())
        if path == ARENA:
            a, b = _only(self.assigned.get(actor, ())), _only(self.spaces.get(actor, ()))
            if a and b and a[1] == b[1]:
                at = max(owner.at, a[0], b[0])
                op = actors.at(parent, at.clock())
                if op and op["class_path"] in GAME and actors.at(actor, at.clock()):
                    return Infrastructure("arena", at, parent, (owner.at, a[0], b[0]), (a[1],))
        return None


def _identity_role(row, path, spawn):
    h, name = row["handle"], row["field_name"]
    body = path in PAWNS or path in CHARACTER_CLASSES
    state = path in PLAYER_STATE_GROUPS
    if row["group_path"] == path:
        if h == 11:
            return OWNER
        if h == 13:
            return INSTIGATOR
        if h == 14 and body:
            return STATE
        if h == spawn and state:
            return SPAWN
    if name in (INSTIGATOR, OWNER) or name == STATE and body or name == SPAWN and state:
        return name
    return None


class _Reader:
    def __init__(self, roster):
        self.roster = roster
        self.actors = roster.actors
        self.spawn = state_routes(roster.build)[SPAWN][0]
        self.world = _World(roster)
        self.pawns = Possession(roster)
        self.writes = []
        self.references = defaultdict(list)
        self.spawned = []
        self.refused = []

    def observe(self, i, row):
        require_field_clock(i, row)
        actor, name = row["actor_net_guid"], row["field_name"]
        path = self.actors.opens.get(actor, {}).get("class_path")
        if not path or actor & 1:
            return
        if path in (ARENA, levitation.MANAGER):
            try:
                self.world.observe(i, row, path)
            except InputError:
                self.world.invalid.add(actor)
                self.refused.append(i)
        if row["object_net_guid"] is not None:
            return
        role = _identity_role(row, path, self.spawn)
        if role is None:
            return
        value = None
        if name == role and row["group_path"] == path and self.actors.on_channel(row):
            try:
                if role in (OWNER, INSTIGATOR):
                    value = actor_ref(row, self.roster.declared)
                elif role == STATE and path in PAWNS:
                    value = self.pawns._value(row)
                else:
                    value = self.roster._value(row)
                # A sonar projectile can attach to a static world object.
                # Preserve the reference, never traverse it as a dynamic actor.
                if value & 1 and role != OWNER:
                    value = None
            except WireError:
                value = None
        if value is None:
            self.refused.append(i)
        at = Position.read(i, row)
        w = Write(at, role, value)
        self.writes.append(w)
        if role in (OWNER, INSTIGATOR):
            self.references[actor].append(w)
        if role in (SPAWN, STATE):
            self.roster.history[actor, role].append((i, at.time_ms, at.packet_id, value))
            if role == SPAWN and value is not None:
                self.spawned.append(row)
        if role == OWNER or path in PAWNS and role in (STATE, INSTIGATOR):
            dynamic = None if value and value & 1 else value
            self.pawns.history[actor, role].append(dict(at.clock(), physical_row_ordinal=i, value=dynamic))

    def finish(self, manifest):
        bodies = player_bodies(manifest, self.spawned)
        players = manifest_subjects(manifest)
        return _Graph(self, bodies, players).finish()


def _paired(owner, instigator):
    return (owner and instigator and owner.value is not None and owner.value == instigator.value
            and owner.at.row < instigator.at.row and owner.at.time_ms == instigator.at.time_ms
            and owner.at.packet_id == instigator.at.packet_id and owner.at.channel == instigator.at.channel)


def _pairs(writes):
    return tuple(Pair(a, b) for a, b in zip(writes, writes[1:])
                 if a.role == OWNER and b.role == INSTIGATOR and _paired(a, b))


def _ordinary(refs, bodies):
    # The existing whole-history comparator permits a missing role. A
    # conflicting role suppresses the shortcut even if the other is unique.
    named = set()
    for role in (OWNER, INSTIGATOR):
        values = {r.value for r in refs if r.role == role and r.value}
        if len(values) > 1 or not values.isdisjoint(bodies.conflicts):
            return None
        named.update(values & bodies.subjects.keys())
    return _only(named)


class _Graph:
    """Update only reverse dependants of each changed actor or body claim."""

    def __init__(self, reader, bodies, players):
        self.reader = reader
        self.actors = reader.actors
        self.bodies, self.players = bodies, players
        self.current = {}
        self.reverse = defaultdict(set)
        self.live = {}
        self.series = defaultdict(list)
        self.candidates, self.replacing = {}, set()
        for actor, op in self.actors.opens.items():
            path = op["class_path"]
            if actor & 1 or not path or (path not in ABILITY_CLASSES and not ability_segment(path)):
                continue
            self.candidates[actor] = Lifetime.read(self.actors, actor)
            writes = reader.references.get(actor, ())
            if len({r.value for r in writes if r.role == INSTIGATOR and r.value}) > 1:
                self.replacing.add(actor)

    def body(self, actor, at):
        op = self.actors.at(actor, at.clock())
        if not op or op["class_path"] not in CHARACTER_CLASSES:
            return None
        link = self.reader.roster.body(actor, at.clock(), at.row + 1)
        subject = self.bodies.subjects.get(actor)
        if (not link or not subject or actor in self.bodies.conflicts
                or self.players.get(link["player_state_net_guid"]) != subject):
            return None
        return Body.read(link)

    def control(self, child, branch, at):
        actor = child if len(branch.steps) == 1 else branch.steps[0].value
        if (actor in self.bodies.subjects or actor in self.bodies.conflicts
                or self.actors.opens[actor]["class_path"] not in PAWNS):
            return None
        p = self.reader.pawns.resolve(actor, at.clock(), at.row + 1)
        if (not p or Body.read(p["source_body"]) != branch.body or p["shared_owner_net_guid"] == child):
            return None
        return Control(at, actor, p["shared_owner_net_guid"], p["pawn_player_state_row_ordinal"],
                       p["instigator_row_ordinal"], p["pawn_owner_row_ordinal"],
                       p["body_owner_row_ordinal"], p["state_owner_row_ordinal"])

    def edge(self, actor, role, at):
        w = self.current.get((actor, role))
        if (w and w.value and not w.value & 1 and w.at.row <= at.row and w.at.time_ms <= at.time_ms
                and w.at.packet_id <= at.packet_id and self.actors.at(w.value, at.clock())):
            return w
        return None

    def branches(self, actor, at, seen, steps=()):
        for role in (OWNER, INSTIGATOR) if steps else (OWNER,):
            w = self.edge(actor, role, at)
            if not w or w.value in seen:
                continue
            path = steps + (w,)
            end = self.body(w.value, at)
            if end:
                yield Branch(path, end)
            elif len(path) < 3 and self.actors.opens[w.value]["class_path"] in ABILITY_CLASSES:
                yield from self.branches(w.value, at, seen | {w.value}, path)

    def observe(self, actor, at):
        if self.candidates[actor].path not in ABILITY_CLASSES or not self.actors.at(actor, at.clock()):
            return None
        first = self.edge(actor, INSTIGATOR, at)
        if not first or first.value == actor:
            return None
        if actor in self.replacing and not _paired(self.current.get((actor, OWNER)), first):
            return None
        body = self.body(first.value, at)
        steps = (first,)
        if not body:
            if self.actors.opens[first.value]["class_path"] not in NESTED:
                return None
            second = self.edge(first.value, INSTIGATOR, at)
            if not second or second.value in (actor, first.value):
                return None
            body = self.body(second.value, at)
            if not body:
                return None
            steps += (second,)
        primary = Branch(steps, body)
        owners = tuple(self.branches(actor, at, {actor}))
        owner = next((p for p in owners if len(p.steps) == 1), None)
        support = tuple(p for p in owners if p.body == body)
        if len(steps) == 2 and not support:
            return None
        return Observation(at, primary, owner, support, self.control(actor, primary, at))

    def refresh(self, actor, at):
        current = self.observe(actor, at)
        prev = self.live.get(actor)
        if prev is not None:
            if current and (prev.primary, prev.owner, prev.corroboration) == (
                    current.primary, current.owner, current.corroboration):
                if current.possession and not prev.possession:
                    confirmed = replace(prev, possession=current.possession)
                    self.series[actor][-1] = self.live[actor] = confirmed
                return
            self.series[actor][-1] = replace(prev, changed_at=at)
            del self.live[actor]
        if current:
            self.series[actor].append(current)
            self.live[actor] = current

    def insert(self, w):
        at, actor = w.at, w.at.actor
        key = actor, w.role
        prior = self.current.get(key)
        self.current[key] = w
        if prior and prior.value:
            self.reverse[prior.value].discard(key)
        if w.value:
            self.reverse[w.value].add(key)
        changed = {actor}
        if w.role == SPAWN:
            # A second claimant also invalidates a previously unique link.
            changed.update(r.value for r in (prior, w) if r and r.value)
        frontier = changed
        for _ in range(4):  # Three O/I edges plus the terminal PlayerState.
            frontier = {a for target in frontier for a, _ in self.reverse.get(target, ())} - changed
            if not frontier:
                break
            changed.update(frontier)
        for candidate in changed & self.candidates.keys():
            if (candidate, INSTIGATOR) in self.current and self.candidates[candidate].includes(at):
                self.refresh(candidate, at)

    def record(self, lifetime):
        actor = lifetime.actor
        refs = tuple(self.reader.references.get(actor, ()))
        observations = tuple(self.series.get(actor, ()))
        pairs = _pairs(refs)
        ordinary = _ordinary(refs, self.bodies)
        world = self.reader.world.resolve(lifetime, refs)
        refusal = None
        if actor in self.actors.conflicts:
            refusal = "lifetime"
            ordinary = world = None
        elif lifetime.path not in ABILITY_CLASSES:
            refusal = "class"
        elif any(w.value is None for w in refs) or actor in self.reader.world.invalid:
            refusal = "invalid_write"
        elif actor in self.replacing and len(pairs) * 2 != len(refs):
            refusal = "unpaired_replacement"
        elif not observations and not world:
            sources = [w.value for w in refs if w.role == INSTIGATOR]
            refusal = "no_live_path" if any(sources) else "cleared" if sources else "no_instigator"
        elif observations and not {w.at.row for w in refs if w.role == INSTIGATOR and w.value}.issubset(
                {o.primary.steps[0].at.row for o in observations}):
            refusal = "partial"
        elif len({o.primary.body.state for o in observations}) > 1:
            refusal = "state_conflict"
        return Record(lifetime, refs, ordinary, observations, pairs, world, refusal)

    def finish(self):
        for w in self.reader.writes:
            self.insert(w)
        records = tuple(self.record(life) for life in sorted(self.candidates.values(), key=lambda a: a.opening))
        return History(records, tuple(self.reader.refused))


def build(directory: Path | str) -> History:
    """Read one main stream. Ordinals are assigned before filtering any fields."""
    directory = Path(directory)
    manifest = load_manifest(directory)
    if manifest["replay_build"] not in BUILDS:
        raise WireError("ability_build")
    reader = _Reader(combat_stream.roster(directory, manifest))
    for i, row in iter_selected(directory / "fields.parquet", FIELDS, lambda b: _mask(b, reader.spawn)):
        reader.observe(i, row)
    return reader.finish(manifest)
