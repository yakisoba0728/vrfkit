"""Prove a bolt hit from the controller cue, ordered flight and terminal indicators."""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass, field
from typing import NamedTuple

from ..parquet import blind_cues, continuous_effects
from ..parquet.export_scan import character_asset
from ..parquet.movement_evidence import Lifetime, Position
from ..parquet.parameters import TAGS, ref, rotation, scalar, small, transform
from ..wire import InputError, Vector, WireError, field_scope, same_number

ONE_SHOT = blind_cues.AT
HEAD = ONE_SHOT + ".EffectContainer"
RECON = character_asset("Hunter/S0/Ability_Q/Projectile_Hunter_Q_RevealBolt")
SHOCK = character_asset("Hunter/S0/Ability_4/Projectile_Hunter_4_ExplosiveBolt")
PROTOTYPE = character_asset("Hunter/S0/Ability_4/AnimationUpdatePrototype/"
                            "Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance")
_EXPLOSIVE = character_asset("Hunter/S0/Ability_4/Ability_Hunter_4_BoltExplosive")
BOLTS = {RECON: character_asset("Hunter/S0/Ability_Q/Ability_Hunter_Q_RevealBolt_Signature"),
         SHOCK: _EXPLOSIVE, PROTOTYPE: _EXPLOSIVE}
_EFFECTS = {
    "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltHit": ("hit", (RECON,)),
    "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltRicochet": ("ricochet", (RECON,)),
    "/Game/Characters/Hunter/S0/Ability_4/FXC_Hunter_4_MolotovBolt_Hit": ("hit", (SHOCK, PROTOTYPE)),
    "/Game/Characters/Hunter/S0/Ability_4/FXC_Hunter_4_MolotovBolt_Ricochet": ("ricochet", (SHOCK, PROTOTYPE)),
}


class Cue(NamedTuple):
    """Controller evidence in the placement report. Bolt effects carry no audio fields."""
    first: Position
    last: Position
    projectile: Lifetime
    status: str
    role: str
    package: str
    sound: str | None
    intensity: float | None
    location: Vector
    rotation: Vector
    start_movement_time: float

    @property
    def live(self):
        return self.status == "live"

    @property
    def bounce(self):
        return self.role == "ricochet"


def read_cue(roster, lives, rows):
    first = rows[0][1]
    if first["field_name"] != HEAD:
        raise WireError("cue_head")
    asset = continuous_effects.container(roster.registry, first)
    package = asset["container_package"]
    if package not in _EFFECTS:
        return None
    if asset["container_path"] != package.rsplit("/", 1)[1] + "_C" or any(not field_scope(r, None) for _, r in rows):
        raise WireError("cue_scope")
    args = blind_cues.arguments(roster, ONE_SHOT, rows, allow_raw=True)
    start = scalar(args["StartMovementTime"], "f")
    if start <= 0 or ref(args["WaitOnReplicationActor"]) or small(args["AllianceFilter"], 3) != 3:
        raise WireError("cue_argument")
    (tag, actor), = continuous_effects.pairs(args["ObjectValues"], "ObjectValues", 11, limit=1)
    if roster.declared.get(TAGS, {}).get(tag) != ("FXC.EffectContext", 0):
        raise WireError("cue_context")
    role, classes = _EFFECTS[package]
    life = lives.get(actor)
    if not life or life.path not in classes:
        raise WireError("cue_projectile")
    if roster.actors.at(actor, first):
        status = "live"
    elif life.start_ms == first["time_ms"] and life.packet_id > first["packet_id"]:
        status = "later"
    else:
        raise WireError("cue_lifetime")
    return Cue(Position.read(*rows[0]), Position.read(*rows[-1]), life, status, role, package, None, None,
               transform(args["248"]), rotation(args["249"]), start)


def rivals(rows, lives):
    """Even an invalid call may carry a competing context in the raw array."""
    targets = set()
    for _, row in rows:
        if row["field_name"] == ONE_SHOT + ".ObjectValues":
            try:
                pairs = continuous_effects.pairs(dict(row, value_str=None), "ObjectValues", 11, limit=2)
            except InputError:
                continue
            actor = pairs[-1][1]
            if actor in lives and lives[actor].path in BOLTS:
                targets.add(actor)
    return sorted(targets)


def _later_packet(after, before):
    return after.follows(before) and after.packet_id > before.packet_id and after.row > before.row


def _same(left, right):
    return all(same_number(a, b) for a, b in zip(left, right, strict=True))


@dataclass(slots=True)
class _Flight:
    cues: list[Cue] = field(default_factory=list)
    indicators: list = field(default_factory=list)
    trails: list = field(default_factory=list)
    movement: list = field(default_factory=list)
    collisions: list = field(default_factory=list)

    def _bounces(self, before, recon):
        # Each pre-stop bounce needs its own earlier cue, trail, count and motion.
        cues = [cue for cue in self.cues if cue.bounce]
        if len(cues) != len(before) or len(self.trails) != len(before) + 1:
            return False
        for indicator, trail in zip(before, self.trails[1:], strict=True):
            at = indicator.at
            ms = at.time_ms
            matching = [cue for cue in cues if cue.last.time_ms == ms and _later_packet(at, cue.last)]
            if len(matching) != 1:
                return False
            trails = [t for t in self.trails[1:] if t.at.time_ms == ms and _later_packet(t.at, at)
                      and _same(t.location, matching[0].location)]
            if (trails != [trail] or sum(m.at.time_ms == ms for m in self.movement) != 1
                    or sum(c.at.time_ms == ms and _later_packet(c.at, at) for c in self.collisions) != 1):
                return False
        count = self.collisions[-1].count if self.collisions else 0
        return (count == len(before) + int(recon) and (not self.collisions or self.collisions[0].count > 0)
                and all(c.delta for c in self.collisions[1:]))

    def terminal(self, stop, owner_write, owner):
        hits = [cue for cue in self.cues if cue.role == "hit"]
        if len(hits) != 1 or any(not cue.live for cue in self.cues):
            return None
        hit = hits[0]
        life = hit.projectile
        if (not owner or owner["class_path"] != BOLTS[life.path] or not stop.follows(owner_write)
                or hit.last.time_ms != stop.time_ms or not _later_packet(stop, hit.last)
                or not self.trails or self.trails[0].at.time_ms != life.start_ms):
            return None
        before, after, destroyed = [], [], []
        for item in self.indicators:
            if item.role == "destroy":
                destroyed.append(item)
            elif _later_packet(stop, item.at):
                before.append(item)
            elif _later_packet(item.at, stop) and item.at.time_ms == stop.time_ms:
                after.append(item)
            else:
                return None
        if (len(after) != 1 or len(destroyed) != 1 or destroyed[0].at.time_ms != life.end_ms
                or not _later_packet(destroyed[0].at, after[0].at)
                or not _same(destroyed[0].location, after[0].location)
                or not self._bounces(before, life.path == RECON)):
            return None
        return hit


def terminal_hits(reader, stops, broken):
    invalid = broken.union(at.actor for at in reader.maximum)
    flights = defaultdict(_Flight)
    for cue in reader.cues:
        actor = cue.projectile.actor
        if actor not in invalid and len(stops[actor]) == 1:
            flights[actor].cues.append(cue)
    for key in ("indicators", "trails", "movement", "collisions"):
        for sample in getattr(reader, key):
            if flight := flights.get(sample.at.actor):
                getattr(flight, key).append(sample)
    for actor, flight in flights.items():
        owners = reader.writes[actor, "Owner"]
        if len(owners) == 1:
            at, guid = owners[0]
            owner = reader.roster.actors.at(guid, at.clock())
            if hit := flight.terminal(stops[actor][0].at, at, owner):
                yield hit
