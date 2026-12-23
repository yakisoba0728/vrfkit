"""Main-stream armor associations in physical row order.

Snapshots are separate observations. A rejected window cuts the timeline.
Damage arrays are ordered at their parent field and a native life pair at
its first parameter. All ordinals refer to the unfiltered fields table.
"""
from __future__ import annotations

from bisect import bisect_right
from collections import defaultdict
from dataclasses import dataclass
from itertools import groupby

from armor_sections import RESET
from armor_wire import PLASMA

MARKERS = {"break", "shield_depleted", "pool_depleted", "regen_start", "regen_end", "force_pool"}


@dataclass(frozen=True)
class Point:
    ordinal: int
    time: int
    packet: int
    channel: int
    item: int
    item_class: str
    opening: int
    section: int | None
    kind: str
    value: int | float | None
    character: int | None = None
    handler: int | None = None
    delta: float | None = None
    index: int | None = None

    def identity(self):
        return {"physical_row_ordinal": self.ordinal, "time_ms": self.time, "packet_id": self.packet,
                "item_net_guid": self.item, "item_class": self.item_class, "actor_open_ordinal": self.opening,
                "section_net_guid": self.section}


def _sample(point):
    if point is None:
        return None
    return {"physical_row_ordinal": point.ordinal, "time_ms": point.time, "kind": point.kind, "value": point.value}


def _pair(owner, instigator):
    if (not owner or not instigator or owner.value != instigator.value
            or (owner.time, owner.packet, owner.channel) != (instigator.time, instigator.packet, instigator.channel)
            or instigator.ordinal - owner.ordinal not in (1, 2)):
        return None
    return {"owner_row_ordinal": owner.ordinal, "instigator_row_ordinal": instigator.ordinal}


class Index:
    """Find same-tick evidence in either order, including multiple commands."""

    def __init__(self, points):
        self.commands, self.pairs = defaultdict(list), defaultdict(list)
        self.depletions, self.pools = defaultdict(list), defaultdict(list)
        owner = None
        for p in points:
            if p.kind in ("clear_owner", "set_owner"):
                self.commands[p.time, p.section, p.value].append(p.ordinal)
            elif p.kind == "owner":
                owner = p
            elif p.kind == "instigator":
                pair = _pair(owner, p)
                if pair:
                    self.pairs[p.time, p.value].append(pair)
            elif p.kind == "damage" and p.value == 0 and p.delta < 0:
                self.depletions[p.time].append(p.ordinal)
            elif p.kind == "pool":
                self.pools[p.time].append(_sample(p))

    def binding(self, p):
        return {**p.identity(), "handler_net_guid": p.value, "character_net_guid": p.character,
                "command_row_ordinals": self.commands[p.time, p.section, p.value],
                "plus_2s_command_row_ordinals": self.commands[p.time + 2000, p.section, p.value],
                "pairs": self.pairs[p.time, p.character]}

    def marker(self, p, damage, pool):
        return {**p.identity(), "kind": p.kind, "value": p.value, "previous_damage": _sample(damage),
                "depleting_damage_row_ordinals": self.depletions[p.time],
                "plus_2s_depleting_damage_row_ordinals": self.depletions[p.time + 2000],
                "previous_pool": _sample(pool), "same_tick_pools": self.pools[p.time]}


class Attachment:
    def __init__(self):
        self.alive = self.binding = self.owner = self.instigator = None

    def change(self, p, previous, prior_tick):
        pair = _pair(self.owner, self.instigator)
        ok = bool(pair and self.owner.value == p.character
                  and self.alive and self.alive.section == p.section
                  and self.binding and self.binding.section == p.section
                  and self.binding.value == p.handler and self.binding.character == p.character)
        before = p.value - p.delta if p.kind == "damage" else None

        def error(sample):
            if sample and sample.value is not None and sample.section == p.section and before is not None:
                return sample.value - before
            return None

        return {**p.identity(), "kind": p.kind, "event_index": p.index, "character_net_guid": p.character,
                "handler_net_guid": p.handler, "pair": pair, "corroborated": ok,
                "alive_row_ordinal": self.alive.ordinal if self.alive else None,
                "binding_row_ordinal": self.binding.ordinal if self.binding else None,
                "life": p.value, "delta": p.delta, "life_minus_delta": before,
                "previous_life": _sample(previous), "previous_tick_life": _sample(prior_tick),
                "previous_residual": error(previous), "previous_tick_residual": error(prior_tick)}


class Pool:
    """Compare a pool decrease with all earlier life writes in this tick.

    Section life changes can repeat an upcoming amount. Retain those rows
    separately so they cannot replace the baseline for that same write.
    A damage observation between writes still updates the baseline.
    """

    def __init__(self):
        self.previous = self.anchor = self.start = None
        self.pending, self.echoes = [], defaultdict(list)

    def section(self, point, tick, corroborated):
        if not corroborated:
            self.anchor = None
            return
        if point.kind == "reset":
            for q in tick:
                if (q.ordinal > point.ordinal and q.kind == "set_life"
                        and (q.section, q.value) == (point.section, point.value)):
                    self.echoes[q.ordinal].append(point.ordinal)
                    return
        self.anchor = point

    def life(self, point):
        previous = self.anchor
        increase = None
        if (previous and previous.section == point.section
                and previous.value is not None and point.value is not None):
            increase = point.value - previous.value
        write = {**_sample(point), "previous_life": _sample(previous), "increase": increase,
                 "regen_start_row_ordinal": self.start.ordinal if self.start else None,
                 "echo_row_ordinals": self.echoes.pop(point.ordinal, [])}
        self.pending.append((point, write))
        self.anchor = point

    def step(self, point):
        previous, writes = self.previous, [data for _, data in self.pending]
        first = point or self.pending[0][0]
        self.pending.clear()
        decrease = previous.value - point.value if point and previous else None
        increase = residual = None
        if writes and all(w["increase"] is not None for w in writes):
            increase = sum(w["increase"] for w in writes)
        if point is None:
            status = "no_pool_write"
        elif previous is None:
            status = "initial"
        elif not writes:
            status = "no_life_write"
        elif increase is None:
            status = "unknown_prior"
        else:
            residual = decrease - increase
            status = "agrees" if abs(residual) <= 1e-5 else "different"
        if point:
            self.previous = point
        return {**first.identity(), "status": status, "pool": _sample(point), "previous_pool": _sample(previous),
                "life_writes": writes, "increase": increase, "decrease": decrease, "residual": residual}


def _reports(points):
    index, attachment, pool = Index(points), Attachment(), Pool()
    previous = damage = None
    for _, group in groupby(points, key=lambda p: p.time):
        tick, prior_tick = list(group), previous
        for p in tick:
            if p.kind == "last_owner":
                attachment.binding = p
                yield "ownership", index.binding(p)
            elif p.kind == "alive":
                attachment.alive = p
            elif p.kind == "owner":
                attachment.owner = p
            elif p.kind == "instigator":
                attachment.instigator = p
            elif p.kind in ("damage", "reset"):
                change = attachment.change(p, previous, prior_tick)
                yield "changes", change
                previous = p
                if p.kind == "damage":
                    damage = p
                pool.section(p, tick, change["corroborated"])
            elif p.kind == "set_life":
                previous = p
                if p.item_class == PLASMA:
                    pool.life(p)
            elif p.kind == "pool":
                yield "pool_steps", pool.step(p)
            elif p.kind in MARKERS:
                yield "markers", index.marker(p, damage, pool.previous)
                if p.kind == "regen_start":
                    pool.start = p
                elif p.kind == "regen_end":
                    pool.start = None
        if pool.pending:
            yield "pool_steps", pool.step(None)


class History:
    def __init__(self):
        self.points, self.cuts = [], []

    def observe(self, rows, event):
        i, row = rows[0]
        if row.get("checkpoint_index") is not None:
            return
        if event is None:
            self.cuts.append(i)
            return
        self.points.append(Point(i, row["time_ms"], row["packet_id"], row["channel_index"], row["actor_net_guid"],
                                 event["item_class"], event["actor_open_ordinal"], event["section_net_guid"],
                                 event["kind"], event["value"], event.get("character_net_guid")))

    def damage(self, rows, event):
        i, row = rows[0]
        if event is None:
            self.cuts.append(i)
            return
        item = event["armor"]
        if item is not None:
            kind = "reset" if event["function"] == RESET else "damage"
            self.points.append(Point(event["array_row_ordinal"], row["time_ms"], row["packet_id"],
                                     row["channel_index"], item["item_net_guid"], item["item_class"],
                                     item["actor_open_ordinal"], item["section_net_guid"], kind, item["life"],
                                     row["actor_net_guid"], row["object_net_guid"], item["delta"], event["event_index"]))

    def reports(self):
        self.cuts.sort()
        per_item = defaultdict(list)
        for point in sorted(self.points, key=lambda p: p.ordinal):
            segment = bisect_right(self.cuts, point.ordinal)
            per_item[point.item, point.opening, segment].append(point)
        for points in per_item.values():
            yield from _reports(points)
