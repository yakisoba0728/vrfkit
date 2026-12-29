"""Immutable generations, field witnesses, custody changes and half-open intervals."""
from __future__ import annotations

from dataclasses import dataclass
from typing import NamedTuple


def one(items):
    sequence = iter(items)
    result = next(sequence, None)
    return result if next(sequence, None) is None else None


def value(write):
    return write.value if write else None


class Generation(NamedTuple):
    guid: int
    opening: int


class Write(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    actor: int
    component: int | None
    key: str
    value: int | bool | tuple[float, float, float] | None

    @classmethod
    def read(cls, i, row, val, key=None):
        return cls(i, row["time_ms"], row["packet_id"], row["actor_net_guid"], row["object_net_guid"],
                   key or row["field_name"], val)

    def clock(self):
        return {"first_row_ordinal": self.row, "packet_id": self.packet_id, "time_ms": self.time_ms}


class Slot(NamedTuple):
    body: int
    index: int
    binding: Write
    contents: Write


class Pickup(NamedTuple):
    first: Write
    last_row: int
    dropped: bool | None
    player: int | None


class Input(NamedTuple):
    row: int
    time_ms: int
    player: int
    body: int
    item: int | None
    button: bool


class Money(NamedTuple):
    row: int
    previous_row: int
    delta: int


class Purchase(NamedTuple):
    buyer: int
    asset: int
    component: int
    registered: bool
    buyer_row: int
    asset_row: int
    session: bool | None
    transaction_source: int | None
    payer: int | None
    fulfillment_row: int | None
    net: Money | None


@dataclass(frozen=True, slots=True)
class Holder:
    body: int
    player: int
    slot: Slot
    hand: Write | None

    def in_hand(self, actor):
        return None if value(self.hand) is None else self.hand.value == actor


@dataclass(frozen=True, slots=True)
class Release:
    item: Generation
    owner: Write
    sender: Holder
    phase: int | None
    target: str
    restriction: Write
    outgoing_slot: Slot
    prior_in_hand: bool | None
    death_event: int | None
    inputs: tuple[Input, ...]
    death_ms: int | None = None
    hit_row: int | None = None

    @property
    def relinquish(self):
        return tuple(note for note in self.inputs if (note.item, note.time_ms) == (self.item.guid, self.owner.time_ms))

    @property
    def button(self):
        return any(note.button for note in self.inputs)


class Proxy(NamedTuple):
    actor: Generation
    kind: str
    reference: Write
    last_owner: Write | None
    silent: Write | None
    closed_ms: int | None
    close_row: int | None
    relaunch_call: Pickup | None = None


@dataclass(frozen=True, slots=True)
class Lift:
    ability: Generation
    item: Generation
    kind: str
    body: int
    player: int
    owner: Write
    instigator: Write
    creator: Write
    start: Write
    origin: Write | None
    target: Write | None
    clear: Write | None
    pickup: Pickup | None
    closed_ms: int | None
    close_row: int | None


@dataclass(frozen=True, slots=True)
class Pull:
    item: Generation
    ability: Generation
    ground: Generation
    body: int
    player: int
    start: Write
    origin: Write | None
    target: Write | None
    clear: Write | None
    receipt_row: int | None
    ended_ms: int | None
    relaunch: Generation | None = None

    @property
    def received(self):
        return self.receipt_row is not None


class Storage(NamedTuple):
    item: Generation
    start: Write
    marker: Write
    flag: Write
    previous: Holder
    end: Write | None
    returned: Holder | None
    rounds_later: int | None
    prior_death: int | None = None
    revival_rows: tuple[int, ...] = ()
    departure: Slot | None = None

    @property
    def complete(self):
        return bool(self.departure and self.returned)


@dataclass(frozen=True, slots=True)
class Receipt:
    item: Generation
    route: str
    release: Release
    pickup: Pickup
    holder: Holder
    owner: Write
    source: Write
    attachment: Write
    proxies: tuple[Proxy, ...]
    pull: Pull | None
    phase: int | None
    relation: str | None
    previous_item: int | None
    replacement: str
    same_class_slot: bool
    same_class_ground: int
    in_hand: bool | None
    equip_within_50: Write | None
    restriction: Write | None
    revival_rows: tuple[int, ...]

    @property
    def confirmed_ms(self):
        return self.holder.slot.contents.time_ms


class Edge(NamedTuple):
    item: Generation
    position: Write
    previous: Write | None
    before: str
    after: str
    holder: Holder | None
    proxy: Proxy | None
    failures: tuple[str, ...]

    @property
    def verified(self):
        return not self.failures


class Interval(NamedTuple):
    item: Generation
    kind: str
    start_ms: int
    end_ms: int | None
    start_row: int
    end_row: int | None
    holder: Holder | None
    proxy: Proxy | None

    def includes(self, ms):
        return self.start_ms <= ms and (self.end_ms is None or ms < self.end_ms)


class Terminal(NamedTuple):
    kind: str
    close_row: int | None
    time_ms: int | None
    phase: int | None
    buy_close: bool
    money: Money | None
    opening_reversal: bool | None

    @property
    def censored(self):
        return self.close_row is None


@dataclass(frozen=True, slots=True)
class Item:
    generation: Generation
    weapon: str
    slot: int
    origin: Holder | None
    purchase: Purchase | None
    edges: tuple[Edge, ...]
    intervals: tuple[Interval, ...]
    terminal: Terminal
    writes: tuple[Write, ...]

    def at(self, time_ms):
        return next((iv for iv in reversed(self.intervals) if iv.includes(time_ms)), None)


@dataclass(frozen=True, slots=True)
class History:
    items: tuple[Item, ...]
    pickups: tuple[Pickup, ...]
    releases: tuple[Release, ...]
    receipts: tuple[Receipt, ...]
    storage: tuple[Storage, ...]
    pulls: tuple[Pull, ...]
    inputs: tuple[Input, ...]
    refused: tuple[int, ...]
    decoys: tuple[Generation, ...]
    gun_calls: int
    positive_slots: int
    departures: int
    input_calls: int | None
    input_checked: bool
    combat_checked: bool
    usable_targets: tuple[Write, ...]
    hand_writes: tuple[Write, ...]
    pulled_writes: tuple[Write, ...]
    origins: tuple[Write, ...]
    lifts: tuple[Lift, ...]

    def item(self, generation):
        return one(item for item in self.items if item.generation == generation)

    def for_player(self, player):
        return (receipt for receipt in self.receipts if receipt.holder.player == player)

    def for_item(self, generation):
        return (receipt for receipt in self.receipts if receipt.item == generation)

    def by_buyer(self, player):
        return (item for item in self.items if item.purchase and item.purchase.buyer == player)

    def by_request_payer(self, player):
        return (item for item in self.items if item.purchase and player is not None and item.purchase.payer == player)

    def releases_by(self, player):
        return (out for out in self.releases if out.sender.player == player)

    def replacement_release(self, receipt):
        if receipt not in self.receipts or receipt.replacement not in ("explicit", "unmarked"):
            return None
        new = receipt.holder
        return one(r for r in self.releases_by(new.player)
                   if r.item.guid == receipt.previous_item and r.owner.time_ms == receipt.owner.time_ms
                   and r.sender.body == new.body and r.sender.slot.index == new.slot.index
                   and r.outgoing_slot.binding == new.slot.binding)

    def held_at(self, player, time_ms):
        for item in self.items:
            iv = item.at(time_ms)
            if iv and iv.holder and iv.holder.player == player:
                yield item

    def hand_evidence(self, body, time_ms):
        for name in ("NewCurrentEquippable", "CurrentEquippable"):
            for write in reversed(self.hand_writes):
                if write.actor == body and write.key == name and write.time_ms <= time_ms:
                    return write
        return None

    def equipped_at(self, player, time_ms):
        for item in self.held_at(player, time_ms):
            holder = item.at(time_ms).holder
            if value(self.hand_evidence(holder.body, time_ms)) == item.generation.guid:
                yield item

    def lifts_by(self, player):
        return (lift for lift in self.lifts if lift.player == player)

    def receipt_for_lift(self, lift):
        if lift.kind != "gun":
            return None
        return one(r for r in self.for_item(lift.item) if r.pull and r.pull.ability == lift.ability
                   and r.pull.start == lift.start and (r.holder.body, r.holder.player) == (lift.body, lift.player))

    def complete_storage(self):
        return (record for record in self.storage if record.complete)

    def unconfirmed(self):
        rows = {r.pickup.first.row for r in self.receipts}
        guns = {i.generation.guid for i in self.items}
        return (p for p in self.pickups if p.first.row not in rows and p.first.value in guns)


    def unconfirmed_evidence(self):
        for pickup in self.unconfirmed():
            edges = [edge for item in self.items for edge in item.edges
                     if edge.verified and edge.item == item.generation and pickup.first.value == edge.item.guid
                     and edge.before == "ground" and edge.after == "flight" and edge.proxy
                     and edge.proxy.relaunch_call and edge.proxy.relaunch_call.first.row == pickup.first.row]
            ms = pickup.first.time_ms
            lifts = [lift for lift in self.lifts if lift.pickup and lift.pickup.first.row == pickup.first.row
                     and lift.clear and lift.clear.time_ms == ms and lift.kind == "gun"
                     and lift.close_row is not None and lift.item.guid == pickup.first.value and lift.closed_ms == ms
                     and (item := self.item(lift.item)) and (item.terminal.close_row, item.terminal.time_ms) == (lift.close_row, ms)]
            edge, lift = one(edges), one(lifts)
            yield UnconfirmedEvidence(pickup, edge if edge and edge.proxy.relaunch_call == pickup else None,
                                      lift if lift and lift.pickup == pickup else None)


class UnconfirmedEvidence(NamedTuple):
    call: Pickup
    relaunch: Edge | None
    lift_at_close: Lift | None
