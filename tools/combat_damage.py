"""Checked ability-caused damage, including placed receivers and explicit zero impacts.

Each call keeps both endpoints, the physical cut, the signed section writes
and the independent damage origin. Attribution uses the transmitted causer
only. Hit positions, casts and human credit cannot be inferred from this view.
"""
from __future__ import annotations

from pathlib import Path
from typing import NamedTuple

from ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES
from ability_lineage import Lifetime, Position
import combat_stream
import damage_calls
from inventory_slots import BUILDS
from wire_bits import FIELDS, InputError, WireError, iter_selected, require_field_keys


Vector = tuple[float, float, float]


class Section(NamedTuple):
    component: int
    name: str | None
    outer: int | None
    life_result: float
    delta: float
    alive: bool


class Hit(NamedTuple):
    at: Position
    last_row: int
    receiver_opening: int
    receiver_class: str | None
    causer: Lifetime
    timing: str
    origin: Vector
    impact: Vector | None
    taken: float
    dealt: float
    timestamp: float
    character: int
    instigator: int
    pawn: int
    player_state: int
    killed: bool
    changes: tuple[Section, ...] | None

    @property
    def projectile(self):
        return ABILITY_CLASSES[self.causer.path].actor_category == "projectile"

    @property
    def in_lifetime(self):
        return self.timing == "in_lifetime"

    @property
    def delta(self):
        """Signed section sum. A missing array stays absent."""
        return None if self.changes is None else sum(v.delta for v in self.changes)

    @property
    def health_decreased(self):
        return any(v.delta < 0 and v.name == "HealthDamageSection" and v.outer == self.at.actor
                   for v in self.changes or ())

    @property
    def character_hit(self):
        """Positive taken amount and net decrement on the referenced live ordinary body."""
        return (self.in_lifetime and self.character == self.at.actor
                and self.receiver_class in CHARACTER_CLASSES and self.taken > 0 and self.timestamp > 0
                and self.delta is not None and self.delta < 0)


class Refusal(NamedTuple):
    first: Position
    last_row: int
    reason: str


class History(NamedTuple):
    hits: tuple[Hit, ...]
    refused: tuple[Refusal, ...]
    other_causers: int
    layout_supported: bool

    def for_causer(self, actor, *, in_lifetime=True):
        return (h for h in self.hits if h.causer.actor == actor and (not in_lifetime or h.in_lifetime))

    def for_receiver(self, actor, *, in_lifetime=True):
        return (h for h in self.hits if h.at.actor == actor and (not in_lifetime or h.in_lifetime))

    def projectiles(self):
        return (h for h in self.hits if h.in_lifetime and h.projectile)

    def character_hits(self):
        return (h for h in self.hits if h.character_hit)


def _timing(lifetime, at):
    if lifetime.includes(at):
        return "in_lifetime"
    if lifetime.packet_id > at.packet_id and lifetime.start_ms >= at.time_ms:
        return "later_open"
    if lifetime.end_packet is not None and lifetime.end_packet < at.packet_id and lifetime.end_ms <= at.time_ms:
        return "closed"
    return "conflict"


def _section(v, registry):
    component = v["ChangedComponent"]
    name, outer = registry.get(component, (None, None)) if component else (None, None)
    return Section(component, name, outer, v["LifeResult"], v["DeltaLife"], v["bAliveAfterChange"])


def _hit(rows, decoder):
    i, first = rows[0]
    at = Position.read(i, first)
    values = decoder.decode(rows)
    actor = values["DamageCauser"]
    actors = decoder.actors
    op = actors.opens.get(actor)
    if not actor or actor & 1 or not op or op["class_path"] not in ABILITY_CLASSES:
        return None
    if actor in actors.conflicts:
        raise WireError("causer_conflict")
    receiver = actors.on_channel(first)
    if not receiver or (at.actor & 1 and decoder.registry.get(at.component, (None,))[0] != "DamageHandlerComponent"):
        raise WireError("damage_receiver")
    causer = Lifetime.read(actors, actor)
    changes = values.get("LifeChangeEvents")
    return Hit(at, rows[-1][0], receiver["physical_row_ordinal"], receiver["class_path"],
               causer, _timing(causer, at), values["DamageOrigin"], values.get("DamageImpactLocation"),
               values["DamageTaken"], values["DamageDealt"], values["NetTimestamp"], values["Character"],
               values["EventInstigator"], values["EventInstigatorPawn"], values["DamagerPlayerState"],
               values["bDamageKilledTarget"], None if changes is None else tuple(_section(v, decoder.registry)
                                                                           for v in changes))


def _read(fields, decoder):
    hits, refused, other = [], [], 0
    for rows in damage_calls.grouped(fields):
        for index, row in rows:
            require_field_keys(index, row)
        try:
            hit = _hit(rows, decoder)
        except InputError as error:
            refused.append(Refusal(Position.read(*rows[0]), rows[-1][0], str(error)))
            continue
        if hit is None:
            other += 1
        else:
            hits.append(hit)
    supported = decoder.build in BUILDS and decoder.version not in {"12.10", "12.11", "13.00"}
    return History(tuple(hits), tuple(refused), other, supported)


def build(directory: Path | str) -> History:
    """Read complete main-stream Base and Point notifications in physical order."""
    directory = Path(directory)
    r = combat_stream.roster(directory)
    if r.build not in BUILDS:
        raise WireError("ability_damage_build")
    decoder = damage_calls.Decoder(r.build, r.declared, r.registry, r.actors)
    return _read(iter_selected(directory / "fields.parquet", FIELDS, combat_stream.damage_mask), decoder)
