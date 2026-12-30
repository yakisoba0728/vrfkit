"""Build independent item, slot, payer, and body indexes in file order."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
from dataclasses import replace
from operator import attrgetter, itemgetter

from ..parquet import gun_requests, life_stream, team_state
from ..parquet.equippable_table import EQUIPPABLE_BY_PATH, FIREARM_CLASSES
from ..parquet.events import event_rows, round_starts
from ..parquet.hold_interactions import SPAWN
from ..parquet.input_actions import NAMES as INPUT_NAMES
from ..parquet.input_event import BUILDS as INPUT_BUILDS
from ..parquet.inventory_slots import INVENTORY, SINGLE
from ..parquet.parameters import split_calls
from ..parquet.phase_clocks import Timeline
from ..parquet.player_identity import PLAYER_STATE_GROUPS
from ..parquet.reader import FieldScan
from ..parquet.roster import OWNER as INFO, Roster
from ..parquet.tactical_signals import DIRECT
from ..wire import WireError, require_u32_keys
from . import _custody_fields as fields
from ._custody_types import Generation, Holder, Money, Purchase, Slot, Write, one, value
from .ultimate_balance import read_main

TIME, ROW = attrgetter("time_ms"), attrgetter("row")


def at(seq, ms, *, before=False):
    n = (bisect_left if before else bisect_right)(seq, ms, key=TIME)
    return seq[n - 1] if n else None


def during(seq, ms):
    return seq[bisect_left(seq, ms, key=TIME):bisect_right(seq, ms, key=TIME)]


def prior(seq, i):
    n = bisect_left(seq, i, key=ROW)
    return seq[n - 1] if n else None


class Index:
    def __init__(self, source, with_inputs):
        self.roster = roster = Roster.read(source)
        self.actors = roster.actors
        self.paths = {k: r["class_path"] for k, r in self.actors.opens.items()}
        self.guns = {k: EQUIPPABLE_BY_PATH[path] for k, path in self.paths.items() if path in FIREARM_CLASSES}
        self.slots = {k: int(kind == "sidearm") for k, (_, kind, _) in self.guns.items()}
        self.writes, self.contents = defaultdict(list), defaultdict(list)
        self.owners, self.picked, self.pulling = defaultdict(list), defaultdict(list), defaultdict(list)
        self.raised, self.net = defaultdict(list), defaultdict(list)
        self.positive, self.departures = defaultdict(list), defaultdict(list)
        self.ever = defaultdict(set)
        self.pickups, self.refused = [], []
        scan = FieldScan(source)
        groups = [fields.PASSIVE, team_state.TEAM, gun_requests.CACHE]
        selected = scan.defer(fields.PROBES, groups=groups, prefixes=[fields.PICKUP])
        life = life_stream.observed(source, roster, scan=scan)
        controls = scan.defer(INPUT_NAMES) if with_inputs and roster.build in INPUT_BUILDS else None
        phases, _ = read_main(source, roster, scan=scan)
        self.timeline = Timeline(phases, round_starts(event_rows(source)))
        self._scan(selected)
        for call in life:
            if call["function"] == life_stream.RAISE:
                self.raised[call["target"]["character_net_guid"]].append(call["first_row_ordinal"])
        self.inputs, self.input_calls = fields.inputs(source, roster, controls) if controls is not None else ((), None)
        self._slots()

    def _scan(self, selected):
        requests = gun_requests.Ledger(self.roster)
        pickups, orders = [], []
        for i, row in selected:
            group, key = row["group_path"], row["field_name"] or ""
            require_u32_keys(i, row, "fields", "time_ms", "packet_id")
            if group == fields.PASSIVE:
                self._observe(requests, i, row)
            elif key.startswith(fields.PICKUP):
                pickups.append((i, row))
            elif group == team_state.TEAM or (key == fields.OWNER and group in (*PLAYER_STATE_GROUPS, INFO)):
                self.roster.observe(i, row, role=key)
            elif group == gun_requests.CACHE:
                orders.append((i, row))
            else:
                self._observe(requests, i, row)
        for run in split_calls(pickups, {fields.ITEM}):
            try:
                call = fields.pickup(self.roster, run)
            except WireError:
                self.refused.append(run[0][0])
                continue
            self.pickups.append(call)
            self.picked[call.first.value, call.first.time_ms].append(call)
        self.fulfilled = {r["purchase"]["actor_net_guid"]: r for r in requests.read(orders)["calls"]
                          if r.get("purchase_status") == "exact_purchase"}

    def _observe(self, requests, i, row):
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        key, group, h = row["field_name"], row["group_path"], row["handle"]
        path = self.paths.get(actor)
        if path == group == fields.PASSIVE:
            key = fields.PASSIVE_SLOTS.get(h, key)
        if (group == gun_requests.MONEY and key == "Money"
                or actor in self.guns and key in fields.MARKERS and group == gun_requests.PURCHASE):
            decode = fields.purchase
        elif actor in self.guns and key in (fields.GUN_FIELDS | {fields.STORE}) or key in fields.ROLES.get(path, ()):
            decode = fields.actor_value
        elif path in DIRECT and (group == INVENTORY and (key in fields.HANDS or key == "ItemSlots" and h in (2, 3))
                                 or group == SINGLE and key == "Contents"):
            decode = fields.inventory
            if key == "ItemSlots":
                key = f"slot_{h - 2}"
            elif key == "Contents":
                key = "contents"
        else:
            return
        if key == "Money" or actor in self.guns and key in gun_requests.PURCHASE_NAMES:
            requests.evidence.observe(self.roster, i, row)
        try:
            if not self.actors.on_channel(row) or group == path == fields.PASSIVE and row["field_name"] != key:
                raise WireError("custody_source")
            result = decode(self.roster, row, path) if decode is fields.actor_value else decode(self.roster, row)
        except WireError:
            self.refused.append(i)
            result = None
        record = Write.read(i, row, result, key)
        history = self.contents[actor, obj] if key == "contents" else self.writes[actor, key]
        if history:
            last = history[-1]
            if last.time_ms > record.time_ms or last.packet_id > record.packet_id:
                raise WireError("custody_order")
            if key == "Money" and last.component == obj and result is not None and last.value is not None:
                self.net[actor, record.time_ms].append(Money(i, last.row, result - last.value))
        history.append(record)
        if key == fields.PULLED and result:
            self.pulling[result, record.time_ms].append(record)
        if key == fields.OWNER and actor in self.guns:
            self.owners[result, record.time_ms].append(record)

    def _slots(self):
        for (actor, component), seq in self.contents.items():
            previous = None
            for write in seq:
                if write.value in self.guns or previous in self.guns:
                    for index in range(2):
                        binding = at(self.seq(actor, f"slot_{index}"), write.time_ms)
                        if value(binding) != component:
                            continue
                        slot = Slot(actor, index, binding, write)
                        if write.value in self.guns:
                            self.positive[write.value, write.time_ms].append(slot)
                            self.ever[write.value].add((actor, index))
                        if previous in self.guns and previous != write.value:
                            self.departures[previous, write.time_ms].append(slot)
                previous = write.value

    def seq(self, actor, key):
        return self.writes.get((actor, key), ())

    def single(self, actor, key, ms):
        return one(during(self.seq(actor, key), ms))

    def fields(self, keys, actor=None):
        if actor is None:
            records = (r for (_, key), writes in self.writes.items() if key in keys for r in writes)
        else:
            records = (r for key in keys for r in self.seq(actor, key))
        return tuple(sorted(records, key=ROW))

    def generation(self, guid):
        return Generation(guid, self.actors.opens[guid]["physical_row_ordinal"])

    def kind(self, guid):
        if guid == 0:
            return "zero"
        path = self.paths.get(guid)
        return "body" if path in DIRECT else fields.PROXY.get(path, "unknown")

    def phase(self, ms):
        point = self.timeline.through(ms)
        return point and point["phase"]

    def number(self, ms):
        return bisect_right(self.timeline.starts, ms, key=itemgetter("time_ms"))

    def close(self, guid):
        end = self.actors.closes.get(guid)
        return (end["time_ms"], end["physical_row_ordinal"]) if end else (None, None)

    def live(self, guid, ms):
        begin = self.actors.opens.get(guid)
        end, _ = self.close(guid)
        return bool(begin and guid not in self.actors.conflicts and begin["time_ms"] <= ms and (end is None or end > ms))

    def body(self, actor, ms):
        if self.paths.get(actor) not in DIRECT or not self.live(actor, ms):
            return None

        def last(who, name):
            entries = self.roster.history.get((who, name), ())
            n = bisect_right(entries, ms, key=itemgetter(1))
            return entries[n - 1][3] if n else None

        state = last(actor, "PlayerState")
        if state and self.live(state, ms):
            claims = (p for p in self.roster.states if self.live(p, ms) and last(p, SPAWN) == actor)
            if one(claims) == state:
                return state
        return None

    def hand(self, actor, ms, before=False):
        for key in fields.HANDS:
            if write := at(self.seq(actor, key), ms, before=before):
                return write
        return None

    def slot(self, body, index, ms, before=False):
        binding = at(self.seq(body, f"slot_{index}"), ms, before=before)
        if value(binding):
            contents = at(self.contents.get((body, binding.value), ()), ms, before=before)
            if value(contents) is not None and contents.time_ms >= binding.time_ms:
                return Slot(body, index, binding, contents)
        return None

    def holder(self, item, body, ms, before=False):
        moment = ms - int(before)
        state = self.body(body, moment)
        index = self.slots[item]
        slot = self.slot(body, index, ms, before)
        if not state or not slot or slot.contents.value != item:
            return None
        if not before and one(self.positive.get((item, ms), ())) != slot:
            return None
        for other, number in self.ever.get(item, ()):
            if (other, number) != (body, index) and self.live(other, moment):
                alternative = self.slot(other, number, ms, before)
                if alternative and alternative.contents.value == item:
                    return None
        return Holder(body, state, slot, self.hand(body, ms, before))

    def delayed(self, owner):
        """Accept exactly the next contents on an unchanged, already bound receiving slot."""
        actor, body, t = owner.actor, owner.value, owner.time_ms
        if not body or self.paths.get(body) not in DIRECT or value(self.single(actor, fields.ATTACH, t)) != body:
            return None
        binding = at(self.seq(body, f"slot_{self.slots[actor]}"), t)
        if not value(binding):
            return None
        seq = self.contents.get((body, binding.value), ())
        pos = bisect_left(seq, t, key=TIME)
        if pos == len(seq) or seq[pos].value != actor or seq[pos].time_ms == t:
            return None
        end = seq[pos].time_ms
        if (not self.live(actor, end) or at(self.seq(actor, fields.OWNER), end) != owner
                or any(g == actor and t <= time < end for g, time in self.positive)
                or any(t <= change.time_ms <= end and change.value != body
                       for key in (fields.SOURCE, fields.ATTACH) for change in self.seq(actor, key))):
            return None
        holder = self.holder(actor, body, end)
        if not holder or holder.slot.binding != binding or holder.player != self.body(body, t):
            return None
        for who, key, expected in ((body, "PlayerState", holder.player), (holder.player, SPAWN, body)):
            if any(t < time <= end and ref != expected for _, time, _, ref in self.roster.history.get((who, key), ())):
                return None
        return replace(holder, hand=self.hand(body, t))

    def departure(self, sender, owner):
        body, slot, actor, t = sender.body, sender.slot, owner.actor, owner.time_ms
        contents = self.contents.get((body, slot.binding.value), ())
        n = bisect_left(contents, t, key=TIME)
        if n >= len(contents):
            return None
        ms = contents[n].time_ms
        out = self.slot(body, slot.index, ms)
        departed = one(self.departures.get((actor, ms), ()))
        if (not out or not departed or out.binding != slot.binding or out.contents.value == actor
                or any(t < w.time_ms <= ms and self.kind(w.value) not in fields.PROXY.values()
                       for w in self.seq(actor, fields.OWNER))):
            return None
        if out == departed:
            return out
        # An explicitly observed clear may precede a reciprocal replacement in this same tick.
        replacement = out.contents.value
        if (ms != t or self.kind(owner.value) != "flight" or replacement not in self.guns
                or out[:3] != departed[:3] or departed.contents.value != 0
                or tuple(during(contents, t)) != (departed.contents, out.contents)):
            return None
        call = one(self.picked.get((replacement, t), ()))
        recipient = self.holder(replacement, body, t)
        receipt = self.single(replacement, fields.OWNER, t)
        if (not call or (call.first.actor, call.player) != (body, sender.player) or call.last_row >= out.contents.row
                or not recipient or recipient.player != sender.player or recipient.slot != out or not self.live(replacement, t)
                or value(receipt) != body or any(value(self.single(replacement, k, t)) != body
                                                 for k in (fields.SOURCE, fields.ATTACH))):
            return None
        order = departed.contents, owner, call.first, out.contents, receipt
        return departed if all(a.row < b.row and a.packet_id <= b.packet_id for a, b in zip(order, order[1:])) else None

    def purchase(self, owner, holder):
        actor, t = owner.actor, owner.time_ms
        buyer, asset = (self.single(actor, k, t) for k in (gun_requests.BUYER, gun_requests.ASSET))
        if (not holder or not value(buyer) or not value(asset) or not self.live(buyer.value, t)
                or buyer.value not in self.roster.states or buyer.component != asset.component
                or buyer.component in (buyer.value, asset.value, holder.body)
                or self.actors.opens[actor]["time_ms"] != t
                or any(len(self.seq(actor, k)) != 1 for k in (gun_requests.BUYER, gun_requests.ASSET))):
            return None
        try:
            gun_requests.default(self.roster.registry, asset.value)
        except WireError:
            return None
        component = buyer.component
        registered = self.roster.registry.get(component) == ("PurchasedItemComponent", actor)
        session, source = (self.single(actor, key, t) for key in (fields.SESSION, fields.PURCHASE_SOURCE))
        call = self.fulfilled.get(actor)
        return Purchase(buyer.value, asset.value, component, registered, buyer.row, asset.row,
                        session.value if session and session.component == component else None,
                        source.value if source and source.component == component else None,
                        call and call["payer_player_state_net_guid"], call and call["first_row_ordinal"],
                        one(self.net.get((buyer.value, t), ())))
