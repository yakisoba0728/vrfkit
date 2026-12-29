"""Independent reset, inventory, movement and native event clocks for a body."""
from __future__ import annotations

import math
from bisect import bisect_left, bisect_right
from collections import defaultdict
from operator import itemgetter

from ..wire import WireError, finite_measurements, require_u32_keys
from .events import event_candidate, event_issue, round_starts

TIME, PACKET = itemgetter("time_ms"), itemgetter("packet_id")
ROW, FIRST, LAST = map(itemgetter, ("physical_row_ordinal", "first_row_ordinal", "last_row_ordinal"))
BEFORE, AFTER = 110, 480
SHIFT, LAG, TEMP = 2000, 50, 12000
GROUPS = ("roundStarted", "switchTeams", "characterDeath", "characterUltimateUsed")


def actor(call, role="target"):
    return call[role]["character_net_guid"]


def earlier(first, last):
    return LAST(first) < FIRST(last) and PACKET(first) < PACKET(last)


def _numbers(value, count, reset, prior):
    inventory = prior and prior["value"]
    return dict(reset_count=count, preceding_reset=FIRST(reset) if reset else None,
                inventory_value=inventory, inventory_row=ROW(prior) if prior else None,
                reset_agrees=count == value if None not in (count, value) else None,
                inventory_agrees=inventory == value if None not in (inventory, value) else None)


class Index:
    def __init__(self, resets, inventory, invalid_from):
        self.invalid_from = invalid_from
        self.resets, self.inventory = defaultdict(list), defaultdict(list)
        for items, table, who, start, end in (
            (resets, self.resets, actor, FIRST, LAST),
            (inventory, self.inventory, itemgetter("actor_net_guid"), ROW, ROW),
        ):
            for item in items:
                seq = table[who(item)]
                if seq and (end(seq[-1]) >= start(item) or TIME(seq[-1]) > TIME(item) or PACKET(seq[-1]) > PACKET(item)):
                    raise WireError("life_order")
                seq.append(item)

    def compare(self, guid, row, value, *, field=False):
        i = ROW(row) if field else FIRST(row)
        resets, writes = self.resets.get(guid, ()), self.inventory.get(guid, ())
        n = bisect_left(resets, i, key=FIRST)
        j = bisect_left(writes, i, key=ROW)
        for seq, idx, end in ((resets, n, LAST), (writes, j, ROW)):
            if idx and (end(seq[idx - 1]) >= i or TIME(seq[idx - 1]) > TIME(row) or PACKET(seq[idx - 1]) > PACKET(row)):
                raise WireError("life_prior_order")
        if self.invalid_from is not None and i >= self.invalid_from:
            n = None
        return _numbers(value, n, resets[n - 1] if n else None, writes[j - 1] if j else None)

    def snapshot(self, guid, inventory, ms, value):
        if self.invalid_from is not None:
            return None
        resets, writes = self.resets.get(guid, ()), self.inventory.get(guid, ())
        n, j = bisect_left(resets, ms, key=TIME), bisect_left(writes, ms, key=TIME)
        if (not j or n < len(resets) and TIME(resets[n]) == ms or j < len(writes) and TIME(writes[j]) == ms
                or writes[j - 1]["object_net_guid"] != inventory or writes[j - 1]["value"] is None):
            return None
        return _numbers(value, n, resets[n - 1] if n else None, writes[j - 1])


def _ordinals(records):
    return [item["event_row_ordinal"] for item in records]


class Events:
    def __init__(self, rows):
        self.starts = round_starts(rows)
        self.records, self.kills, self.uses = [], [], []
        self.switches = defaultdict(list)
        for i, row in enumerate(rows):
            key = event_candidate(row, *GROUPS)
            if key:
                try:
                    status = event_issue(row, key, "event_group") or "decoded"
                except (KeyError, TypeError, ValueError):
                    status = "event_fields"
                item = dict(event_row_ordinal=i, time_ms=row["time1"], group=row["group"], word0=row["word0"],
                            word1=row["word1"], status=status)
                self.records.append(item)
                if status != "decoded":
                    continue
                if key == "switchTeams":
                    self.switches[TIME(item)].append(i)
                elif key == "characterDeath":
                    self.kills.append(item)
                elif key == "characterUltimateUsed":
                    self.uses.append(item)
        self.times = sorted(self.switches)

    def _start(self, at):
        index = bisect_right(self.starts, at, key=TIME)
        return self.starts[index - 1] if index else None

    def at(self, ms):
        start = self._start(ms)
        if not start:
            return dict(round=None, round_age_ms=None, round_event_row=None, switch_event_row=None)
        i = bisect_right(self.times, ms)
        switch = None
        if i and self.times[i - 1] >= TIME(start):
            items = self.switches[self.times[i - 1]]
            switch = items[0] if len(items) == 1 else items
        return dict(round=start["round"], round_age_ms=ms - TIME(start), round_event_row=start["event_row_ordinal"],
                    switch_event_row=switch)

    def resurrection(self, call):
        ms, caster, target = TIME(call), actor(call, "caster"), actor(call)
        start = self._start(ms)
        deaths = [item for item in self.kills if start and TIME(start) <= TIME(item) <= ms]

        def kills(guid):
            return _ordinals(d for d in deaths if d["word0"] == guid and d["word1"] != guid)

        def uses(t):
            return _ordinals(u for u in self.uses if u["word0"] == caster and 0 <= t - TIME(u) <= LAG)

        cast, revived = kills(caster), kills(target)
        return dict(caster_kill_rows=cast, target_kill_rows=revived, target_death_rows=_ordinals(
                    d for d in deaths if d["word1"] == target),
                    caster_kills_agree=len(cast) == (call["caster_kills"] or 0),
                    target_kills_agree=len(revived) == (call["target_kills"] or 0),
                    ultimate_rows=uses(ms), shifted_ultimate_rows=uses(ms + SHIFT))

    def temporary(self, call):
        ms, target = TIME(call), actor(call)

        def nearby(t):
            return _ordinals(r for r in self.kills if r["word1"] == target and abs(t - TIME(r)) <= LAG)

        def eligible(t, *, same=True, current=True):
            start = self._start(t)
            return [u for u in self.uses if (u["word0"] == target) == same and 0 <= t - TIME(u) <= TEMP
                    and bool(start and TIME(start) <= TIME(u)) == current]

        uses = eligible(ms)
        times = set(map(TIME, uses))
        return dict(ultimate_rows=_ordinals(uses), ultimate_time_ms=next(iter(times)) if len(times) == 1 else None,
                    death_rows=nearby(ms), shifted_ultimate_rows=_ordinals(eligible(ms + SHIFT)),
                    shifted_death_rows=nearby(ms + SHIFT), other_actor_ultimate_rows=_ordinals(eligible(ms, same=False)),
                    out_of_round_ultimate_rows=_ordinals(eligible(ms, current=False)))


def _near(resets):
    import numpy as np
    import pyarrow as pa

    keys = np.array(sorted({actor(r) << 32 | TIME(r) for r in resets}), dtype=np.uint64)

    def select(batch):
        for key in ("character_net_guid", "time_ms"):
            if batch[key].null_count or not pa.types.is_uint32(batch[key].type):
                raise WireError("movement key")
        actors = batch["character_net_guid"].to_numpy().astype(np.uint64)
        times = batch["time_ms"].to_numpy().astype(np.uint64)
        pos = np.searchsorted(keys, actors << 32 | times)
        left, right = keys[(pos - 1).clip(0)], keys[pos.clip(max=len(keys) - 1)]
        return pa.array(((pos > 0) & (left >> 32 == actors) & ((left & 0xffffffff) + AFTER >= times))
                        | ((pos < len(keys)) & (right >> 32 == actors) & ((right & 0xffffffff) <= times + BEFORE)))

    return select


def _measure(reset, entry):
    if not entry:
        return None
    ms, packet, i, row = entry
    xyz, yaw = [row["pos_" + axis] for axis in "xyz"], row["yaw"]
    if not finite_measurements((*xyz, yaw)):
        raise WireError("life_motion_value")

    def error(value):
        return abs((yaw - value + 180) % 360 - 180)

    x, y, z = reset["translation"]
    expected = reset["yaw_degrees"]
    return dict(movement_row_ordinal=i, time_ms=ms, packet_id=packet, movement_tick=row["timestamp"],
                position=xyz, yaw_degrees=yaw, horizontal_cm=math.hypot(x - xyz[0], y - xyz[1]),
                vertical_cm=abs(z - xyz[2]), yaw_error_degrees=error(expected),
                opposite_sign_error_degrees=error(-expected), half_yaw_error_degrees=error(expected / 2))


def compare_motion(source, resets):
    if not resets:
        return
    records = defaultdict(list)
    columns = ("time_ms", "packet_id", "character_net_guid", "timestamp", "yaw", "pos_x", "pos_y", "pos_z")
    for i, row in source.records("movement", columns, select=_near(resets)):
        require_u32_keys(i, row, "movement", "timestamp", "packet_id")
        seq = records[row["character_net_guid"]]
        if seq and (seq[-1][0] > TIME(row) or seq[-1][1] > PACKET(row) or seq[-1][2] >= i):
            raise WireError("life_motion_order")
        seq.append((TIME(row), PACKET(row), i, row))
    for call in resets:
        seq = records[actor(call)]
        ms = TIME(call)
        i = bisect_left(seq, (ms, PACKET(call)))
        before = seq[i - 1] if i and seq[i - 1][0] >= ms - BEFORE else None
        after = seq[i] if i < len(seq) and seq[i][0] <= ms + AFTER else None
        call["movement"] = dict(previous=_measure(call, before), following=_measure(call, after))
