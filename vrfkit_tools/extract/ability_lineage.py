"""Track instigator paths at the exact physical cuts where their evidence changes."""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass, replace
from operator import attrgetter
from pathlib import Path
from typing import NamedTuple

from ..parquet import Export
from ..parquet.ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES, ability_segment
from ..parquet.export_scan import character_asset
from ..parquet.hold_interactions import SPAWN, state_routes
from ..parquet.inventory_slots import BUILDS, actor_ref
from ..parquet.movement_evidence import Lifetime, Position
from ..parquet.player_identity import PLAYER_STATE_GROUPS, manifest_subjects, player_bodies
from ..parquet.reader import match_labels
from ..parquet.roster import PLAYER_STATE, Body, Roster
from ..parquet.tactical_signals import BODY_CLASSES, PAWNS
from ..wire import InputError, WireError, require_u32_keys
from ._infrastructure import ASSIGNED, POOL, SPACE, Infrastructure, World

OWNER, INSTIGATOR, STATE = "Owner", "Instigator", PLAYER_STATE
NESTED = PAWNS | {character_asset(asset) for asset in ("Guide/S0/Ability_X/Pawn_Guide_X_Pack",
                  "Killjoy/S0/Ability_E/Pawn_Killjoy_E_Turret", "Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2")}


class Write(NamedTuple):
    at: Position
    role: str
    value: int | None


class Branch(NamedTuple):
    steps: tuple[Write, ...]
    body: Body

    @property
    def route(self):
        return "".join(entry.role[0] for entry in self.steps)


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
    owner: Branch | None
    corroboration: tuple[Branch, ...]
    possession: Control | None = None
    changed_at: Position | None = None

    @property
    def deferred(self):
        return self.at.row > self.primary.steps[0].at.row

    @property
    def split(self):
        return bool(self.owner and self.owner.body.state != self.primary.body.state)

    @property
    def player(self):
        return None if self.split else self.primary.body.state


class Pair(NamedTuple):
    owner: Write
    instigator: Write


def _paired(a, b):
    if not a or not b or a.value is None or a.value != b.value or a.at.row >= b.at.row:
        return False
    return (a.at.channel, a.at.time_ms, a.at.packet_id) == (b.at.channel, b.at.time_ms, b.at.packet_id)


def _positive(refs, role):
    return {w.value for w in refs if w.role == role and w.value}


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
        if self.refusal or not self.observations or any(o.split for o in self.observations):
            return None
        states = {o.player for o in self.observations}
        return self.first.player if len(states) == 1 else None

    @property
    def first_control(self):
        previous = None
        for observation in self.observations:
            if previous and (previous.changed_at != observation.at or previous.primary != observation.primary):
                break
            if observation.possession:
                return observation.possession
            previous = observation
        return None

    @property
    def delayed_confirmation(self):
        proof = self.first_control
        if proof and not self.first.deferred and proof.at.row > self.first.at.row:
            return proof
        return None

    @property
    def existing(self):
        item = self.first
        if not item or self.refusal or item.split or item.deferred:
            return False
        if self.ordinary_body and self.ordinary_body != item.primary.body.actor:
            return False
        if any(len(_positive(self.references, role)) > 1 for role in (OWNER, INSTIGATOR)):
            return False
        return len(item.primary.steps) == 1 or bool(item.possession and item.possession.at.row == item.at.row)

    @property
    def role(self):
        if self.infrastructure:
            return "infrastructure"
        if not self.first or self.refusal:
            return "unresolved"
        if any(o.split for o in self.observations):
            return "split"
        if len(_positive(self.references, INSTIGATOR)) > 1:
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
        return (o for record in self.records for o in record.observations if o.primary.body.state == player)

    def splits(self):
        return (o for record in self.records for o in record.observations if o.split)

    def additional(self):
        return (r for r in self.records if r.ordinary_body is None and r.player and not r.existing)


def _role_maps(spawn_slot):
    common = {11: OWNER, 13: INSTIGATOR}
    pawn = {**common, 14: STATE}
    player = {**common, spawn_slot: SPAWN}
    both = {**pawn, spawn_slot: SPAWN}
    by_path = dict.fromkeys((*PAWNS, *CHARACTER_CLASSES), pawn)
    for path in PLAYER_STATE_GROUPS:
        by_path[path] = both if path in by_path else player
    return common, by_path


def _route(row, path, routes):
    named = row["field_name"]
    if path == row["group_path"] and row["handle"] in routes:
        return routes[row["handle"]]
    return named if named in routes.values() else None


def _probe(spawn_slot):
    import pyarrow as pa
    import pyarrow.compute as pc

    by_name = match_labels("field_name", (OWNER, INSTIGATOR, STATE, SPAWN, ASSIGNED, POOL))
    slots = pa.array([11, 13, 14, spawn_slot], type=pa.uint32())

    def probe(batch):
        labels = pc.or_kleene(by_name(batch), pc.is_in(batch["handle"], value_set=slots))
        return pc.and_kleene(pc.is_null(batch["object_net_guid"]), labels)

    return probe


class _Bindings:
    def __init__(self, roster):
        self.roster, self.actors = roster, roster.actors
        self.world = World(roster)
        self.slots = state_routes(roster.build)
        self.references = defaultdict(list)
        self.spawns, self.writes, self.refused = [], [], []

    def read(self, source):
        spawn_slot = self.slots[SPAWN][0]
        common, by_path = _role_maps(spawn_slot)
        for i, row in source.fields(groups=(SPACE,), mask=_probe(spawn_slot)):
            require_u32_keys(i, row, "fields", "time_ms", "packet_id")
            actor = row["actor_net_guid"]
            opened = self.actors.opens.get(actor)
            if not opened or not (path := opened.get("class_path")) or actor & 1:
                continue
            try:
                self.world.observe(path, i, row)
            except InputError:
                self.refused.append(i)
            if row["object_net_guid"] is not None or not (role := _route(row, path, by_path.get(path, common))):
                continue
            value = None
            if row["group_path"] == path and row["field_name"] == role and self.actors.on_channel(row):
                try:
                    if role in (OWNER, INSTIGATOR):
                        value = actor_ref(row, self.roster.declared)
                    else:
                        value = self.roster._decode(row, role)
                    if role != OWNER and value & 1:
                        value = None
                except WireError:
                    value = None
            if value is None:
                self.refused.append(i)
            write = Write(Position.read(i, row), role, value)
            self.writes.append(write)
            if role in (OWNER, INSTIGATOR):
                self.references[actor].append(write)
            else:
                self.roster.history[actor, role].append((i, row["time_ms"], row["packet_id"], value))
                if role == SPAWN and value is not None:
                    self.spawns.append(row)
        self.bodies = player_bodies(source.info, self.spawns)
        self.players = manifest_subjects(source.info)


class _Lineage:
    """Update only those actors whose paths can reach the changed write."""
    def __init__(self, evidence):
        self.data = evidence
        self.actors, self.roster = evidence.actors, evidence.roster
        self.lives = {a: Lifetime.read(self.actors, a) for a, row in self.actors.opens.items()
                      if not a & 1 and row["class_path"]
                      and (row["class_path"] in ABILITY_CLASSES or ability_segment(row["class_path"]))}
        self.replacing = {actor for actor in self.lives if len(_positive(evidence.references[actor], INSTIGATOR)) > 1}
        self.heads, self.reverse, self.history = {}, defaultdict(set), defaultdict(list)

    def _body(self, guid, at):
        if guid in self.data.bodies.conflicts or not (subject := self.data.bodies.subjects.get(guid)):
            return None
        opened = self.actors.at(guid, at.clock())
        if opened and opened["class_path"] in CHARACTER_CLASSES:
            link = self.roster.link(guid, at.clock(), at.row + 1)
            if link and self.data.players.get(link.state) == subject:
                return link
        return None

    def _prior(self, actor, key, at):
        write = self.heads.get((actor, key))
        if write and write.value and not write.value & 1 and at.follows(write.at):
            return write
        return None

    def _edge(self, actor, role, at):
        write = self._prior(actor, role, at)
        return write if write and self.actors.at(write.value, at.clock()) else None

    def _control(self, actor, primary, at):
        pawn = actor if len(primary.steps) == 1 else primary.steps[0].value
        bodies = self.data.bodies
        path = self.actors.opens[pawn]["class_path"]
        if pawn in bodies.subjects or pawn in bodies.conflicts or path not in PAWNS:
            return None
        link = primary.body
        if self.actors.opens[link.actor]["class_path"] != BODY_CLASSES[path]:
            return None
        state = self._prior(pawn, STATE, at)
        source = self._prior(pawn, INSTIGATOR, at)
        if not state or state.value != link.state or not source or source.value != link.actor:
            return None
        owners = [self._prior(key, OWNER, at) for key in (pawn, link.actor, link.state)]
        if any(not o for o in owners) or len({o.value for o in owners}) != 1:
            return None
        shared = owners[0].value
        if shared in (pawn, actor, link.actor, link.state):
            return None
        return Control(at, pawn, shared, state.at.row, source.at.row, *(o.at.row for o in owners))

    def _support(self, actor, at, seen, chain=()):
        for role in ((OWNER, INSTIGATOR) if chain else (OWNER,)):
            edge = self._edge(actor, role, at)
            if not edge or edge.value in seen:
                continue
            route = (*chain, edge)
            body = self._body(edge.value, at)
            if body:
                yield Branch(route, body)
            elif len(route) < 3 and self.actors.opens[edge.value]["class_path"] in ABILITY_CLASSES:
                yield from self._support(edge.value, at, seen | {edge.value}, route)

    def _resolve(self, actor, at):
        if self.lives[actor].path not in ABILITY_CLASSES or not self.actors.at(actor, at.clock()):
            return None
        first = self._edge(actor, INSTIGATOR, at)
        if not first or first.value == actor:
            return None
        if actor in self.replacing and not _paired(self.heads.get((actor, OWNER)), first):
            return None
        path = [first]
        body = self._body(first.value, at)
        if not body:
            if self.actors.opens[first.value]["class_path"] not in NESTED:
                return None
            second = self._edge(first.value, INSTIGATOR, at)
            if not second or second.value in {actor, first.value}:
                return None
            body = self._body(second.value, at)
            if body is None:
                return None
            path.append(second)
        main = Branch(tuple(path), body)
        branches = tuple(self._support(actor, at, {actor}))
        confirmed = tuple(b for b in branches if b.body == body)
        if len(path) == 2 and not confirmed:
            return None
        direct = next((b for b in branches if len(b.steps) == 1), None)
        return Observation(at, main, direct, confirmed, self._control(actor, main, at))

    def _update(self, actor, at):
        records = self.history[actor]
        current = self._resolve(actor, at)
        if records and records[-1].changed_at is None:
            previous = records[-1]
            if current and (previous.primary, previous.owner, previous.corroboration) == (
                    current.primary, current.owner, current.corroboration):
                if current.possession and not previous.possession:
                    records[-1] = replace(previous, possession=current.possession)
                return
            records[-1] = replace(previous, changed_at=at)
        if current:
            records.append(current)

    def _apply(self, write):
        actor, at = write.at.actor, write.at
        key = actor, write.role
        old = self.heads.get(key)
        self.heads[key] = write
        if old and old.value:
            self.reverse[old.value].discard(key)
        if write.value:
            self.reverse[write.value].add(key)
        affected = {actor}
        if write.role == SPAWN:
            affected.update(link.value for link in (old, write) if link and link.value)
        pending = affected.copy()
        # A terminal state plus no more than three ownership links.
        for _ in range(4):
            pending = {source for target in pending for source, _ in self.reverse.get(target, ())} - affected
            if not pending:
                break
            affected.update(pending)
        # A write normally reaches only a few actors. Intersecting a set
        # with the lifetime dict would walk the full dict on every write.
        for child in affected:
            life = self.lives.get(child)
            if life is not None and (child, INSTIGATOR) in self.heads and life.includes(at):
                self._update(child, at)

    def _record(self, life):
        actor = life.actor
        refs = tuple(self.data.references[actor])
        observed = tuple(self.history[actor])
        bindings = tuple(Pair(a, b) for a, b in zip(refs, refs[1:])
                         if a.role == OWNER and b.role == INSTIGATOR and _paired(a, b))
        sampled = [_positive(refs, role) for role in (OWNER, INSTIGATOR)]
        valid = all(len(named) <= 1 and not self.data.bodies.conflicts.intersection(named) for named in sampled)
        named = set.union(*sampled) & self.data.bodies.subjects.keys()
        ordinary = next(iter(named)) if valid and len(named) == 1 else None
        infrastructure = self.data.world.resolve(life, refs)
        used = {obs.primary.steps[0].at.row for obs in observed}
        error = None
        if actor in self.actors.conflicts:
            ordinary = infrastructure = None
            error = "lifetime"
        elif life.path not in ABILITY_CLASSES:
            error = "class"
        elif any(w.value is None for w in refs) or actor in self.data.world.invalid:
            error = "invalid_write"
        elif actor in self.replacing and len(bindings) * 2 != len(refs):
            error = "unpaired_replacement"
        elif not observed and not infrastructure:
            values = [w.value for w in refs if w.role == INSTIGATOR]
            error = "no_live_path" if any(values) else "cleared" if values else "no_instigator"
        elif any(w.at.row not in used for w in refs if w.role == INSTIGATOR and w.value):
            error = "partial"
        elif len({obs.primary.body.state for obs in observed}) > 1:
            error = "state_conflict"
        return Record(life, refs, ordinary, observed, bindings, infrastructure, error)

    def finish(self):
        for write in self.data.writes:
            self._apply(write)
        return History(tuple(self._record(life) for life in sorted(self.lives.values(), key=attrgetter("opening"))),
                       tuple(self.data.refused))


def build(root: Path) -> History:
    source = Export.open(root)
    if source.build not in BUILDS:
        raise WireError("ability_build")
    reader = _Bindings(Roster.read(source))
    reader.read(source)
    return _Lineage(reader).finish()
