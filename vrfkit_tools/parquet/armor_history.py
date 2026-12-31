"""Ordered item lifetimes. Rejected windows cut all dependent histories."""
from __future__ import annotations

from bisect import bisect_right
from collections import defaultdict
from dataclasses import dataclass
from itertools import groupby
from operator import attrgetter

from .armor_sections import RESET
from .armor_wire import PLASMA

MARKERS = {"break", "shield_depleted", "pool_depleted", "regen_start", "regen_end", "force_pool"}


@dataclass(frozen=True, slots=True)
class Point:
    row: int
    time: int
    packet: int
    channel: int
    item: int
    name: str
    opening: int
    section: int | None
    kind: str
    value: float | int | None
    character: int | None = None
    handler: int | None = None
    delta: float | None = None
    index: int | None = None

    def identity(self):
        return dict(physical_row_ordinal=self.row, time_ms=self.time, packet_id=self.packet,
                    actor_open_ordinal=self.opening, item_net_guid=self.item, item_class=self.name,
                    section_net_guid=self.section)

    def sample(self):
        return dict(physical_row_ordinal=self.row, time_ms=self.time, kind=self.kind, value=self.value)


def _pair(owner, instigator):
    position = attrgetter("time", "packet", "channel", "value")
    if (owner and instigator and position(owner) == position(instigator) and instigator.row - owner.row in (1, 2)):
        return dict(owner_row_ordinal=owner.row, instigator_row_ordinal=instigator.row)
    return None


class TickEvidence:
    """Include matching commands on either side of the write and report the +2 s control."""

    def __init__(self, stream):
        self.commands, self.pairs = defaultdict(list), defaultdict(list)
        self.losses, self.pools = defaultdict(list), defaultdict(list)
        owner = None
        for p in stream:
            if p.kind in ("set_owner", "clear_owner"):
                self.commands[p.time, p.section, p.value].append(p.row)
            elif p.kind == "owner":
                owner = p
            elif p.kind == "instigator":
                if pair := _pair(owner, p):
                    self.pairs[p.time, p.value].append(pair)
            elif p.kind == "pool":
                self.pools[p.time].append(p.sample())
            elif p.kind == "damage" and p.value == 0 and p.delta < 0:
                self.losses[p.time].append(p.row)

    def binding(self, p):
        return dict(p.identity(), handler_net_guid=p.value, character_net_guid=p.character,
                    command_row_ordinals=self.commands[p.time, p.section, p.value],
                    plus_2s_command_row_ordinals=self.commands[p.time + 2000, p.section, p.value],
                    pairs=self.pairs[p.time, p.character])

    def marker(self, p, damage, pool):
        return dict(p.identity(), kind=p.kind, value=p.value, previous_damage=damage and damage.sample(),
                    previous_pool=pool and pool.sample(), same_tick_pools=self.pools[p.time],
                    depleting_damage_row_ordinals=self.losses[p.time],
                    plus_2s_depleting_damage_row_ordinals=self.losses[p.time + 2000])


class Regeneration:
    def __init__(self):
        self.start, self.pool, self.anchor = None, None, None
        self.writes, self.echoes = [], defaultdict(list)

    def measured(self, p, tick, valid):
        if not valid:
            self.anchor = None
            return
        if p.kind == "reset":
            echo = next((q for q in tick if q.row > p.row and q.kind == "set_life"
                         and q.section == p.section and q.value == p.value), None)
            if echo:
                self.echoes[echo.row].append(p.row)
                return
        self.anchor = p

    def life(self, p):
        prior = self.anchor
        delta = None
        if prior and prior.section == p.section and None not in (p.value, prior.value):
            delta = p.value - prior.value
        record = dict(p.sample(), increase=delta, previous_life=prior and prior.sample(),
                      regen_start_row_ordinal=self.start and self.start.row, echo_row_ordinals=self.echoes.pop(p.row, []))
        self.writes.append((p, record))
        self.anchor = p

    def step(self, pool):
        previous = self.pool
        source = pool or self.writes[0][0]
        writes = [record for _, record in self.writes]
        self.writes.clear()
        change = previous.value - pool.value if previous and pool else None
        added, residual = None, None
        if writes and all(row["increase"] is not None for row in writes):
            added = sum(row["increase"] for row in writes)
        if not pool:
            status = "no_pool_write"
        elif not previous:
            status = "initial"
        elif not writes:
            status = "no_life_write"
        elif added is None:
            status = "unknown_prior"
        else:
            residual = change - added
            status = "agrees" if abs(residual) <= 1e-5 else "different"
        self.pool = pool or previous
        return dict(source.identity(), status=status, pool=pool and pool.sample(), previous_pool=previous and previous.sample(),
                    life_writes=writes, increase=added, decrease=change, residual=residual)


def _change(point, state, previous, prior_tick):
    owner, sender, alive, binding = (state.get(key) for key in ("owner", "instigator", "alive", "last_owner"))
    pair = _pair(owner, sender)
    verified = bool(pair and owner.value == point.character and alive and binding
                    and binding.section == point.section == alive.section and binding.value == point.handler
                    and binding.character == point.character)
    before = point.value - point.delta if point.kind == "damage" else None

    def difference(sample):
        if sample and sample.section == point.section and sample.value is not None and before is not None:
            return sample.value - before
        return None

    return dict(point.identity(), kind=point.kind, event_index=point.index, character_net_guid=point.character,
                handler_net_guid=point.handler, pair=pair, corroborated=verified, alive_row_ordinal=alive and alive.row,
                binding_row_ordinal=binding and binding.row, life=point.value, delta=point.delta, life_minus_delta=before,
                previous_life=previous and previous.sample(), previous_tick_life=prior_tick and prior_tick.sample(),
                previous_residual=difference(previous), previous_tick_residual=difference(prior_tick))


def _reports(points):
    index, regen, state = TickEvidence(points), Regeneration(), {}
    last, damage = None, None
    for _, group in groupby(points, attrgetter("time")):
        tick, prior_tick = list(group), last
        for p in tick:
            if p.kind in {"owner", "instigator", "alive", "last_owner"}:
                state[p.kind] = p
                if p.kind == "last_owner":
                    yield "ownership", index.binding(p)
            elif p.kind in ("reset", "damage"):
                change = _change(p, state, last, prior_tick)
                last = p
                if p.kind == "damage":
                    damage = p
                regen.measured(p, tick, change["corroborated"])
                yield "changes", change
            elif p.kind == "set_life":
                last = p
                if p.name == PLASMA:
                    regen.life(p)
            elif p.kind == "pool":
                yield "pool_steps", regen.step(p)
            elif p.kind in MARKERS:
                yield "markers", index.marker(p, damage, regen.pool)
                if p.kind in ("regen_start", "regen_end"):
                    regen.start = p if p.kind == "regen_start" else None
        if regen.writes:
            yield "pool_steps", regen.step(None)


class History:
    def __init__(self):
        self.points, self.cuts = [], []

    def observe(self, rows, event, *, damage=False):
        i, row = rows[0]
        if row.get("checkpoint_index") is not None:
            return
        if event is None:
            self.cuts.append(i)
            return
        clock = row["time_ms"], row["packet_id"], row["channel_index"]
        if damage:
            armor = event["armor"]
            if not armor:
                return
            kind = "reset" if event["function"] == RESET else "damage"
            point = Point(event["array_row_ordinal"], *clock, armor["item_net_guid"], armor["item_class"],
                          armor["actor_open_ordinal"], armor["section_net_guid"], kind, armor["life"],
                          row["actor_net_guid"], row["object_net_guid"], armor["delta"], event["event_index"])
        else:
            point = Point(i, *clock, row["actor_net_guid"], event["item_class"], event["actor_open_ordinal"],
                          event["section_net_guid"], event["kind"], event["value"], event.get("character_net_guid"))
        self.points.append(point)

    def reports(self):
        self.cuts.sort()
        populations = defaultdict(list)
        for point in sorted(self.points, key=attrgetter("row")):
            populations[point.item, point.opening, bisect_right(self.cuts, point.row)].append(point)
        for stream in populations.values():
            yield from _reports(stream)
