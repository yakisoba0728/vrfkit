"""Opt-in physical gun custody, independent of purchases, input and equip state.

A recording's (GUID, opening ordinal) pair identifies the item, never a class
or a proxy. An edge is admitted from verified writes through a millisecond.
The recipient is linked before the pickup call. A partial edge and its failed
checks survive as evidence but cannot supply a confirmed receipt.
"""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from dataclasses import dataclass, replace
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest
import combat_evidence
import combat_stream
from continuous_values import small, transform
from effect_links import actor_ref
from equippable_table import EQUIPPABLE_BY_PATH, FIREARM_CLASSES
import extract_input_actions as inputs
import extract_ultimate_balance as balance
import gun_requests as requests
import input_event
from inventory_slots import (BUILDS, INVENTORY, LEGACY, SHIFTED, SINGLE, row_reference, slot_value)
import life_stream
from resource_respawns import DIRECT
from team_state import TEAM
from wire_bits import (FIELDS, PendingTuples, WireError, check_typed_column, empty_payload, event_rows,
                       require_field_clock, same_coordinates, text_mask)

FLIGHT = "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C"
GROUND = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C"
PASSIVE = ("/Game/Characters/Paprika/S0/Passive/Ability_Paprika_Passive_Telekinesis"
           ".Ability_Paprika_Passive_Telekinesis_C")
OWNER, SOURCE, ATTACH = "Owner", "Instigator", "AttachParent"
RESTRICT, PERSIST = "PreventPickupCharacter", "bInPersistentData"
STORE, PICKUP = "MulticastOnItemMovedToPersistentData", "MulticastItemPickedUp"
PARAMS = "/Script/ShooterGame.ShooterCharacter:" + PICKUP
ITEM, FLAG = PICKUP + ".Item", PICKUP + ".bCurrentWasDropped"
F_ITEM, G_ITEM, SILENT = "MyEquippable_0", "MyEquippable", "bIsSilentDrop"
EQUIP, LEGACY_EQUIP = "NewCurrentEquippable", "CurrentEquippable"
CREATOR, PULLED = "CreatedByCharacter", "PulledEquippable"
START, USABLE = "LevitateTargetStart Location", "UsableTarget"
BUYER, ASSET = "PurchasingPlayerState", "Purchaseable"
PURCHASE_SOURCE, SESSION = "PurchasableTransactionSource", "bIsCurrentSessionPurchase"
PROXY = {FLIGHT: "flight", GROUND: "ground"}
SPIKE = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C"
PASSIVE_FIELDS = {11: OWNER, 13: SOURCE, 58: CREATOR, 59: USABLE, 60: START, 61: PULLED}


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

    def clock(self):
        return dict(time_ms=self.time_ms, packet_id=self.packet_id, first_row_ordinal=self.row)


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
    """A buyer marker, optional request and net movement. None proves a price."""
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
        return tuple(i for i in self.inputs if i.item == self.item.guid and i.time_ms == self.owner.time_ms)

    @property
    def button(self):
        return any(i.button for i in self.inputs)


class Proxy(NamedTuple):
    actor: Generation
    kind: str
    reference: Write
    last_owner: Write | None
    silent: Write | None
    closed_ms: int | None
    close_row: int | None
    # Same-ms pickup call and restriction without reciprocal body custody.
    relaunch_call: Pickup | None = None


@dataclass(frozen=True, slots=True)
class Lift:
    """A live gun or Spike target. A pickup call does not prove custody."""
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
    # A flight after a released pull is not a receipt. Its own lifetime
    # bounds an asynchronous clear of the passive.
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
        return self.departure is not None and self.returned is not None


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
        """Time at which both ownership and the independent slot witness exist."""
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


class UnconfirmedEvidence(NamedTuple):
    """Independent witnesses for a gun call. Neither grants a receipt."""
    call: Pickup
    relaunch: Edge | None
    lift_at_close: Lift | None


class Interval(NamedTuple):
    item: Generation
    kind: str
    start_ms: int
    end_ms: int | None
    start_row: int
    end_row: int | None
    holder: Holder | None
    proxy: Proxy | None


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
        """The last through-ms interval. Endpoints are half-open and opens can be censored."""
        return next((t for t in reversed(self.intervals)
                     if t.start_ms <= time_ms and (t.end_ms is None or time_ms < t.end_ms)), None)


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
    usable_targets: tuple[Write, ...] = ()
    hand_writes: tuple[Write, ...] = ()
    pulled_writes: tuple[Write, ...] = ()
    origins: tuple[Write, ...] = ()
    lifts: tuple[Lift, ...] = ()

    def item(self, generation):
        return next((item for item in self.items if item.generation == generation), None)

    def for_player(self, player):
        return (r for r in self.receipts if r.holder.player == player)

    def for_item(self, generation):
        return (r for r in self.receipts if r.item == generation)

    def by_buyer(self, player):
        """Return items recording this buyer, including starts with no proven monetary debit."""
        return (s for s in self.items if s.purchase and s.purchase.buyer == player)

    def by_request_payer(self, player):
        """A teammate request must independently establish the payer."""
        return (s for s in self.items if s.purchase and s.purchase.payer is not None
                and s.purchase.payer == player)

    def releases_by(self, player):
        return (r for r in self.releases if r.sender.player == player)

    def replacement_release(self, receipt):
        """Find the outgoing item on a confirmed replacement in the recipient's slot."""
        if (receipt.previous_item is None or receipt.replacement not in ("explicit", "unmarked")
                or receipt not in self.receipts):
            return None
        holder = receipt.holder
        return _one(r for r in self.releases_by(holder.player)
                    if r.item.guid == receipt.previous_item and r.owner.time_ms == receipt.owner.time_ms
                    and r.sender.body == holder.body and r.sender.slot.index == holder.slot.index
                    and r.outgoing_slot.binding == holder.slot.binding)

    def held_at(self, player, time_ms):
        for item in self.items:
            interval = item.at(time_ms)
            if interval and interval.holder and interval.holder.player == player:
                yield item

    def hand_evidence(self, body, time_ms):
        """Most recent hand field. A body can still own other weapons."""
        legacy = None
        for w in reversed(self.hand_writes):
            if w.actor == body and w.time_ms <= time_ms:
                if w.key == EQUIP:
                    return w
                if legacy is None:
                    legacy = w
        return legacy

    def equipped_at(self, player, time_ms):
        """Require both a live held interval and the separate hand pointer."""
        for item in self.held_at(player, time_ms):
            body = item.at(time_ms).holder.body
            if _value(self.hand_evidence(body, time_ms)) == item.generation.guid:
                yield item

    def lifts_by(self, player):
        return (lift for lift in self.lifts if lift.player == player)

    def receipt_for_lift(self, lift):
        """Only a verified recipient slot on this gun can supply a receipt."""
        if lift.kind == "gun":
            return _one(r for r in self.for_item(lift.item)
                        if r.pull and r.pull.start == lift.start and r.pull.ability == lift.ability
                        and r.holder.player == lift.player and r.holder.body == lift.body)
        return None

    def complete_storage(self):
        return (s for s in self.storage if s.complete)

    def unconfirmed(self):
        confirmed = {r.pickup.first.row for r in self.receipts}
        guns = {item.generation.guid for item in self.items}
        return (p for p in self.pickups if p.first.value in guns and p.first.row not in confirmed)

    def unconfirmed_evidence(self):
        """Join only unique physical witnesses to the exact unconfirmed call."""
        flights, lifts, closing = defaultdict(list), defaultdict(list), {}
        for item in self.items:
            terminal = item.terminal
            if terminal.close_row is not None and terminal.time_ms is not None:
                closing[item.generation] = (terminal.close_row, terminal.time_ms)
            for edge in item.edges:
                call = edge.proxy and edge.proxy.relaunch_call
                if (call and edge.verified and edge.item == item.generation and call.first.value == edge.item.guid
                        and edge.before == "ground" and edge.after == "flight"):
                    flights[call.first.row].append(edge)
        for lift in self.lifts:
            call = lift.pickup
            if not call or not lift.clear or lift.close_row is None:
                continue
            ms = call.first.time_ms
            if (lift.kind == "gun" and call.first.value == lift.item.guid and lift.clear.time_ms == ms
                    and lift.closed_ms == ms and closing.get(lift.item) == (lift.close_row, ms)):
                lifts[call.first.row].append(lift)
        for call in self.unconfirmed():
            flight = _one(flights.get(call.first.row, ()))
            lift = _one(lifts.get(call.first.row, ()))
            yield UnconfirmedEvidence(call, flight if flight and flight.proxy.relaunch_call == call else None,
                                      lift if lift and lift.pickup == call else None)


def _one(values):
    it = iter(values)
    value = next(it, None)
    return value if next(it, None) is None else None


def _read(i, row, value, name=None):
    return Write(i, row["time_ms"], row["packet_id"], row["actor_net_guid"], row["object_net_guid"],
                 name or row["field_name"], value)


def _shape(roster, row, handle, crc, column="value_i64"):
    group, name = row["group_path"], row["field_name"]
    if (roster.build not in BUILDS or row["handle"] != handle or row["compatible_checksum"] != crc
            or roster.declared.get(group, {}).get(handle) != (name, crc)
            or not same_coordinates(row, row)):
        raise WireError("item_declaration")
    check_typed_column(row, column, "item_column")


def _reference(roster, row, h, crc):
    _shape(roster, row, h, crc)
    value = row_reference(row)
    if value & 1:
        raise WireError("item_dynamic")
    return value


def _flag(roster, row, h, crc):
    _shape(roster, row, h, crc, "value_bool")
    return bool(small(row, 1, "value_bool"))


def _restrict(version):
    if version <= "11.08":
        return 57
    if version <= "11.11":
        return 58
    if version <= "12.08":
        return 57
    return 55


def _usable(registry, value):
    if not value & 1:
        return value
    # Static map objects can be targeted independently of any equippable.
    label, level = registry.get(value, (None, None))
    name, world = registry.get(level, (None, None))
    map_name, package = registry.get(world, (None, None))
    root, parent = registry.get(package, (None, None))
    if (not label or not all(v and v & 1 for v in (level, world, package))
            or name != "PersistentLevel" or not map_name or not root or not root.startswith("/Game/Maps/")
            or root.rsplit("/", 1)[-1] != map_name or parent is not None):
        raise WireError("target_level")
    return value


def _actor_value(roster, row, path, version):
    name, h = row["field_name"], row["handle"]
    if row["object_net_guid"] is not None or row["group_path"] != path:
        raise WireError("item_actor")
    if name in (OWNER, SOURCE):
        value = actor_ref(row, roster.declared)
        if value & 1:
            raise WireError("item_dynamic")
        return value
    if name == ATTACH:
        return _reference(roster, row, 4, 3846863854)
    if path in FIREARM_CLASSES:
        if name == RESTRICT:
            return _reference(roster, row, _restrict(version), 1492247966)
        if name == PERSIST:
            return _flag(roster, row, 14, 4104327948)
    if path == FLIGHT:
        if name == F_ITEM:
            return _reference(roster, row, 15 if version <= "11.10" else 16, 3821026743)
        if name == SILENT and h in (14, 15):
            return _flag(roster, row, h, 3219112714)
    if path == GROUND:
        if name == G_ITEM:
            return _reference(roster, row, 15, 1963593980)
        if name == "LastOwner":
            return _reference(roster, row, 16, 1947103186)
        if name == SILENT:
            return _flag(roster, row, 17, 3219112714)
    if path == PASSIVE:
        if name == CREATOR:
            return _reference(roster, row, 58, 2035145197)
        if name == PULLED:
            return _reference(roster, row, 61, 3530381729)
        if name == USABLE:
            _shape(roster, row, 59, 3870250942)
            return _usable(roster.registry, row_reference(row))
        if name == START:
            _shape(roster, row, 60, 2714477478, "value_str")
            return transform(row)
    raise WireError("item_scope")


def _inventory(roster, row):
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    name, group = row["field_name"], row["group_path"]
    if not obj or obj & 1 or obj == actor or not same_coordinates(row, row):
        raise WireError("slot_component")
    if group == INVENTORY:
        if roster.registry.get(obj) != ("InventoryComponent", actor):
            raise WireError("inventory_outer")
        if name == EQUIP:
            return _reference(roster, row, 22 if roster.build in SHIFTED else 21, 3387035138)
        if name == LEGACY_EQUIP:
            h = 28 if roster.build in LEGACY else 30 if roster.build in SHIFTED else 29
            return _reference(roster, row, h, 1729235497)
    elif obj in roster.registry:
        label, outer = roster.registry[obj]
        if outer not in (None, actor) or label not in (None, "ItemSlot"):
            raise WireError("slot_outer")
    h = row["handle"]
    if roster.declared.get(group, {}).get(h) != (name, row["compatible_checksum"]):
        raise WireError("slot_declaration")
    _, value = slot_value(row, roster.build)
    return value[0][1] if group == SINGLE else value


def _pickup(roster, rows):
    i, head = rows[0]
    group, h = head["group_path"], head["handle"]
    opening = roster.actors.on_channel(head)
    if (roster.build not in BUILDS or not opening or opening["class_path"] not in DIRECT
            or group != opening["class_path"] + "_ClassNetCache"
            or head["object_net_guid"] is not None or h not in (8, 9, 10)
            or h == 10 and not opening["class_path"].endswith("/Mage_PC.Mage_PC_C")
            or roster.declared.get(group, {}).get(h) != (PICKUP, 2414716831)
            or len(rows) not in (1, 2)):
        raise WireError("pickup_route")
    declared = roster.declared.get(PARAMS, {})
    for j, (index, row) in enumerate(rows):
        name, crc = (("Item", 605665233), ("bCurrentWasDropped", 2730324422))[j]
        if (not same_coordinates(head, row) or index != i + j or row["handle"] != h
                or row["field_name"] != PICKUP + "." + name or row["compatible_checksum"] != crc
                or declared.get(j) != (name, crc)):
            raise WireError("pickup_parameter")
        check_typed_column(row, "value_i64" if not j else "value_bool", "pickup_column")
    item = row_reference(head)
    if not item or item & 1:
        raise WireError("pickup_reference")
    body = roster.body(head["actor_net_guid"], head, i)
    flag = bool(small(rows[1][1], 1, "value_bool")) if len(rows) == 2 else None
    return Pickup(_read(i, head, item), rows[-1][0], flag, body and body["player_state_net_guid"])


DECOY = ("/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2"
         ".Pawn_Stealth_4_Decoy_V2_C")
ROLES = {
    FLIGHT: {F_ITEM, SILENT},
    GROUND: {G_ITEM, "LastOwner", SILENT},
    PASSIVE: {OWNER, SOURCE, CREATOR, PULLED, START, USABLE},
}
GUN_FIELDS = {OWNER, SOURCE, ATTACH, PERSIST, RESTRICT}
INVENTORY_FIELDS = {"ItemSlots", EQUIP, LEGACY_EQUIP}
PURCHASE_FIELDS = {SESSION, PURCHASE_SOURCE, BUYER, ASSET}


def _mask(lives):
    from wire_bits import group_slots
    calls = group_slots(life_stream.CACHES, lives.handles)
    groups = pa.array([TEAM, requests.CACHE, PASSIVE])
    members = pa.array(sorted(set.union(GUN_FIELDS, INVENTORY_FIELDS, PURCHASE_FIELDS,
                                        *ROLES.values(), {"Money", "Contents", STORE})))
    series = "^(" + "|".join((*life_stream.ROUTES, PICKUP)) + ")"

    def keep(batch):
        mask = text_mask(batch, "field_name", pc.is_in, members)
        for selection in (calls(batch), text_mask(batch, "group_path", pc.is_in, groups),
                          text_mask(batch, "field_name", pc.match_substring_regex, series)):
            mask = pc.or_kleene(mask, selection)
        return mask
    return keep


def _persistence(roster, row, path):
    h, cache = row["handle"], path + "_ClassNetCache"
    if (row["object_net_guid"] is not None or row["group_path"] != cache or h not in (0, 1)
            or not same_coordinates(row, row) or not empty_payload(row)
            or row["compatible_checksum"] is not None
            or roster.declared.get(cache, {}).get(h) != (STORE, 1442559848)):
        raise WireError("storage_marker")
    check_typed_column(row, None, "storage_overlay")
    return True


def _purchase_value(roster, row):
    if row["field_name"] in (ASSET, BUYER):
        return requests._property(roster, row)
    obj = row["object_net_guid"]
    label, outer = roster.registry.get(obj, (None, None))
    if (not obj or obj & 1 or obj in roster.actors.opens or label not in (None, "PurchasedItemComponent")
            or outer not in (None, row["actor_net_guid"])):
        raise WireError("purchase_component")
    if row["field_name"] == SESSION:
        return _flag(roster, row, 3, 813917227)
    _shape(roster, row, 5, 2048697847)
    return small(row, 5, "value_i64")


def _input(directory, manifest, roster, pending, counts):
    def wanted(v):
        return v["tag"] == 8 or v["tag"] == 0 and v["code"] == 6 and v["pressed"]

    for record in inputs.observations(directory, manifest, counts, Counter(), collected=pending, want=wanted):
        row = record["identity"]
        mapped, value = record["association"], record["input"]
        if (record["status"] != "decoded" or mapped["status"] != "mapped"
                or row["object_net_guid"] is not None):
            continue
        opening = roster.actors.on_channel(row)
        if not opening or opening["class_path"] + "_ClassNetCache" != inputs.CONTROLLER:
            continue
        i = record["player_parameter"]["physical_row_ordinal"]
        body, player = mapped["character_net_guid"], mapped["state_net_guid"]
        prior = roster.body(body, row, i)
        if prior and prior["player_state_net_guid"] == player:
            yield Input(i, row["time_ms"], player, body, value.get("item_net_guid"), value["tag"] == 0)


def _at(seq, ms, *, before=False):
    pos = (bisect_left if before else bisect_right)(seq, ms, key=lambda w: w.time_ms)
    return seq[pos - 1] if pos else None


def _during(seq, ms):
    pos = bisect_left(seq, ms, key=lambda w: w.time_ms)
    return seq[pos:bisect_right(seq, ms, lo=pos, key=lambda w: w.time_ms)]


def _prior(seq, row):
    pos = bisect_left(seq, row, key=lambda w: w.row)
    return seq[pos - 1] if pos else None


def _value(w):
    return w.value if w is not None else None


class _Book:
    """Build independent indexes. Never use arrival order across actors as a tie-break."""

    def __init__(self, roster):
        self.roster = roster
        self.actors = roster.actors
        self.version = roster.build.rpartition("-")[-1]
        self.paths = {a: row["class_path"] for a, row in self.actors.opens.items()}
        self.guns = {a: EQUIPPABLE_BY_PATH[p] for a, p in self.paths.items() if p in FIREARM_CLASSES}
        self.slots = {a: int(kind == "sidearm") for a, (_, kind, _) in self.guns.items()}
        self.writes = defaultdict(list)
        self.contents = defaultdict(list)
        self.owners = defaultdict(list)
        self.picked = defaultdict(list)
        self.pulling = defaultdict(list)
        self.net = defaultdict(list)
        self.fulfills = {}
        self.pickups, self.inputs, self.refused = [], (), []
        self.raised = defaultdict(list)
        self.input_calls = None
        self.positive = defaultdict(list)
        self.ever = defaultdict(set)
        self.departures = defaultdict(list)
        self.timeline = None

    def read(self, directory, manifest, with_inputs):
        lives = life_stream.Stream(self.roster)
        inventory = PendingTuples(_mask(lives), FIELDS, limit_bytes=64 << 20)
        capture = inputs.pending_rows() if with_inputs and self.roster.build in input_event.BUILDS else None
        collect = (inventory, capture) if capture is not None else (inventory,)
        phases, _ = balance._read(directory, self.roster, collect=collect)
        starts = balance.Rounds(list(event_rows(directory))).starts
        self.timeline = balance.phase_clocks.Timeline(phases, starts)
        ledger = requests.Ledger(self.roster)
        pickup_rows, request_rows = [], []
        for i, row in inventory.dict_rows(directory / "fields.parquet"):
            key, group, h = row["field_name"] or "", row["group_path"], row["handle"]
            require_field_clock(i, row)
            if group == PASSIVE:
                self.observe(ledger, i, row)
            elif key.startswith(PICKUP):
                pickup_rows.append((i, row))
            elif key.startswith(life_stream.ROUTES) or group in life_stream.CACHES and h in lives.handles:
                lives.rows.append((i, row))
            elif group == TEAM:
                self.roster.observe(i, row)
            elif group == requests.CACHE:
                request_rows.append((i, row))
            else:
                self.observe(ledger, i, row)
        for rows in requests.split_calls(pickup_rows, {ITEM}):
            try:
                call = _pickup(self.roster, rows)
            except WireError:
                self.refused.append(rows[0][0])
                continue
            self.pickups.append(call)
            self.picked[call.first.value, call.first.time_ms].append(call)
        for rows in requests.split_calls(request_rows, requests.HEADS):
            ledger.call(rows)
        for call in ledger.results()["calls"]:
            if call.get("purchase_status") == "exact_purchase":
                self.fulfills[call["purchase"]["actor_net_guid"]] = call
        for call in lives.calls():
            if call["status"] == "decoded" and call["function"] == life_stream.life.RAISE:
                target = call["target"]["character_net_guid"]
                self.raised[target].append(call["first_row_ordinal"])
        if capture is not None:
            counts = Counter()
            self.inputs = tuple(_input(directory, manifest, self.roster, capture, counts))
            self.input_calls = counts["calls"]
        self.index_slots()

    def observe(self, ledger, i, row):
        actor, obj, group = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
        path, key, h = self.paths.get(actor), row["field_name"], row["handle"]
        if group == path == PASSIVE:
            key = PASSIVE_FIELDS.get(h, key)
        if key == OWNER and group in (*life_stream.PLAYER_STATE_GROUPS, life_stream.OWNER):
            self.roster.observe(i, row)
            return
        args = (self.roster, row)
        if key == "Money" and group == requests.MONEY:
            read = requests._property
        elif actor in self.guns and key in PURCHASE_FIELDS and group == requests.PURCHASE:
            read = _purchase_value
        elif actor in self.guns and key == STORE:
            read, args = _persistence, (*args, path)
        elif (actor in self.guns and key in GUN_FIELDS or key in ROLES.get(path, ())):
            read, args = _actor_value, (*args, path, self.version)
        elif path in DIRECT and (group == INVENTORY and key in INVENTORY_FIELDS
                                 and (key != "ItemSlots" or h in (2, 3))
                                 or group == SINGLE and key == "Contents"):
            key = ("contents" if group == SINGLE else f"slot_{h - 2}" if key == "ItemSlots" else key)
            read = _inventory
        else:
            return
        if key == "Money" or key in requests.PURCHASE_NAMES and actor in self.guns:
            ledger.evidence.observe(self.roster, i, row)
        try:
            if not self.actors.on_channel(row):
                raise WireError("item_channel")
            if group == path == PASSIVE and key != row["field_name"]:
                raise WireError("passive_field")
            value = read(*args)
        except WireError:
            self.refused.append(i)
            value = None  # invalidate the previous write, including a previous null
        w = _read(i, row, value, key)
        seq = self.contents[actor, obj] if key == "contents" else self.writes[actor, key]
        if seq and (seq[-1].time_ms > w.time_ms or seq[-1].packet_id > w.packet_id):
            raise WireError("custody_order")
        if (key == "Money" and seq and seq[-1].component == obj
                and value is not None and seq[-1].value is not None):
            self.net[actor, w.time_ms].append(Money(i, seq[-1].row, value - seq[-1].value))
        seq.append(w)
        if key == PULLED and value:
            self.pulling[value, w.time_ms].append(w)
        if key == OWNER and actor in self.guns:
            self.owners[value, w.time_ms].append(w)

    def seq(self, actor, key):
        return self.writes.get((actor, key), ())

    def single(self, actor, key, ms):
        return _one(_during(self.seq(actor, key), ms))

    def phase(self, ms):
        return balance._phase(self.timeline, ms)

    def number(self, ms):
        return bisect_right(self.timeline.starts, ms, key=lambda r: r["time_ms"])

    def slot(self, body, index, ms, *, before=False):
        binding = _at(self.seq(body, f"slot_{index}"), ms, before=before)
        if not _value(binding):
            return None
        contents = _at(self.contents.get((body, binding.value), ()), ms, before=before)
        if contents and contents.value is not None and contents.time_ms >= binding.time_ms:
            return Slot(body, index, binding, contents)
        return None

    def hand(self, body, ms, *, before=False):
        return (_at(self.seq(body, EQUIP), ms, before=before)
                or _at(self.seq(body, LEGACY_EQUIP), ms, before=before))

    def generation(self, actor):
        return Generation(actor, self.actors.opens[actor]["physical_row_ordinal"])

    def close(self, actor):
        return self.actors.closes.get(actor)

    def index_slots(self):
        for (body, obj), writes in self.contents.items():
            previous = None
            for w in writes:
                if w.value in self.guns or previous in self.guns:
                    for index in (0, 1):
                        binding = _at(self.seq(body, f"slot_{index}"), w.time_ms)
                        if _value(binding) != obj:
                            continue
                        slot = Slot(body, index, binding, w)
                        if w.value in self.guns:
                            self.positive[w.value, w.time_ms].append(slot)
                            self.ever[w.value].add((body, index))
                        if previous in self.guns and previous != w.value:
                            self.departures[previous, w.time_ms].append(slot)
                previous = w.value

    def live(self, actor, ms):
        opened, end = self.actors.opens.get(actor), self.close(actor)
        return bool(opened and actor not in self.actors.conflicts
                    and opened["time_ms"] <= ms and (not end or end["time_ms"] > ms))

    def body(self, pawn, ms):
        # Initial SpawnedCharacter can follow the first Classic within the ms.
        if self.paths.get(pawn) not in DIRECT or not self.live(pawn, ms):
            return None
        def latest(actor, prop):
            links = self.roster.history.get((actor, prop), ())
            n = bisect_right(links, ms, key=lambda x: x[1])
            return links[n - 1][3] if n else None

        player = latest(pawn, "PlayerState")
        if (player and self.live(player, ms)
                and _one(state for state in self.roster.states if self.live(state, ms)
                         and latest(state, life_stream.SPAWN) == pawn) == player):
            return player
        return None

    def holder(self, item, body, ms, *, before=False):
        at = ms - int(before)
        player = self.body(body, at)
        if not player:
            return None
        index = self.slots[item]
        slot = self.slot(body, index, ms, before=before)
        if (not slot or slot.contents.value != item
                or not before and _one(self.positive.get((item, ms), ())) != slot):
            return None
        for other, number in self.ever.get(item, ()):
            if (other, number) == (body, index) or not self.live(other, at):
                continue
            alt = self.slot(other, number, ms, before=before)
            if alt and alt.contents.value == item:
                return None
        return Holder(body, player, slot, self.hand(body, ms, before=before))

    def late_holder(self, item, w):
        """Slot replication can lag a verified transfer. Never backdate the interval."""
        body = w.value
        if (not body or self.paths.get(body) not in DIRECT
                or _value(self.single(item, ATTACH, w.time_ms)) != body):
            return None
        binding = _at(self.seq(body, f"slot_{self.slots[item]}"), w.time_ms)
        if not _value(binding):
            return None
        seq = self.contents.get((body, binding.value), ())
        pos = bisect_left(seq, w.time_ms, key=lambda s: s.time_ms)
        if pos >= len(seq) or seq[pos].value != item or seq[pos].time_ms == w.time_ms:
            return None
        ms = seq[pos].time_ms
        if (not self.live(item, ms) or _at(self.seq(item, OWNER), ms) != w
                or any(w.time_ms <= u.time_ms <= ms and u.value != body
                       for k in (SOURCE, ATTACH) for u in self.seq(item, k))
                or any(gun == item and w.time_ms <= time < ms for gun, time in self.positive)):
            return None
        holder = self.holder(item, body, ms)
        if holder and holder.slot.binding == binding and holder.player == self.body(body, w.time_ms):
            for actor, key, expected in ((body, "PlayerState", holder.player), (holder.player, life_stream.SPAWN, body)):
                if any(w.time_ms < time <= ms and ref != expected
                       for _, time, _, ref in self.roster.history.get((actor, key), ())):
                    return None
            return replace(holder, hand=self.hand(body, w.time_ms))
        return None

    def departure(self, sender, owner):
        actor, t = owner.actor, owner.time_ms
        body = sender.body
        slot = sender.slot
        seq = self.contents.get((body, slot.binding.value), ())
        n = bisect_left(seq, t, key=lambda s: s.time_ms)
        if n >= len(seq):
            return None
        ms = seq[n].time_ms
        out = self.slot(body, slot.index, ms)
        departure = _one(self.departures.get((actor, ms), ()))
        if (not out or not departure or out.binding != slot.binding or out.contents.value == actor
                or any(t < w.time_ms <= ms and _kind(self, w.value) not in ("flight", "ground")
                       for w in self.seq(actor, OWNER))):
            return None
        if departure == out:
            return out
        # A physical clear can precede a distinct reciprocal pickup within the same ms.
        item = out.contents.value
        if (ms != t or _kind(self, owner.value) != "flight" or item not in self.guns
                or departure.binding != out.binding or departure.index != out.index
                or departure.body != out.body or departure.contents.value != 0
                or tuple(_during(seq, ms)) != (departure.contents, out.contents)):
            return None
        pickup = _one(self.picked.get((item, ms), ()))
        receipt = self.single(item, OWNER, ms)
        holder = self.holder(item, body, ms)
        if (not pickup or pickup.first.actor != body or pickup.player != sender.player
                or pickup.last_row >= out.contents.row or not holder or holder.player != sender.player
                or holder.slot != out or not self.live(item, ms) or _value(receipt) != body
                or any(_value(self.single(item, key, ms)) != body for key in (SOURCE, ATTACH))):
            return None
        order = (departure.contents, owner, pickup.first, out.contents, receipt)
        if all(a.row < b.row and a.packet_id <= b.packet_id for a, b in zip(order, order[1:])):
            return departure
        return None

    def purchase(self, item, first, origin):
        t = first.time_ms
        buyer, asset = (self.single(item, key, t) for key in (BUYER, ASSET))
        if (not origin or not _value(buyer) or not _value(asset) or not self.live(buyer.value, t)
                or buyer.value not in self.roster.states or buyer.component != asset.component
                or buyer.component in (asset.value, buyer.value, origin.body)
                or self.actors.opens[item]["time_ms"] != t
                or any(len(self.seq(item, key)) != 1 for key in (BUYER, ASSET))):
            return None
        try:
            requests._default(self.roster.registry, asset.value)
        except WireError:
            return None
        obj = buyer.component
        registered = self.roster.registry.get(obj) == ("PurchasedItemComponent", item)
        session, source = (self.single(item, name, t) for name in (SESSION, PURCHASE_SOURCE))
        call = self.fulfills.get(item)
        payer = call["payer_player_state_net_guid"] if call else None
        return Purchase(buyer.value, asset.value, obj, registered, buyer.row, asset.row,
                        session.value if session and session.component == obj else None,
                        source.value if source and source.component == obj else None, payer,
                        call and call["first_row_ordinal"], _one(self.net.get((buyer.value, t), ())))

    def proxy(self, item, kind, w):
        actor, t = w.value, w.time_ms
        if (not self.live(actor, t) or self.actors.opens[actor]["time_ms"] != t
                or _one(self.owners.get((actor, t), ())) != w):
            return None
        ref = _one(self.seq(actor, F_ITEM if kind == "flight" else G_ITEM))
        if not ref or ref.time_ms != t or ref.value != item or not self.live(item, t):
            return None
        end = self.close(actor)
        return Proxy(self.generation(actor), kind, ref, self.single(actor, "LastOwner", t),
                     self.single(actor, SILENT, t), end and end["time_ms"],
                     end and end["physical_row_ordinal"])

    def next_pulled(self, start):
        seq = self.seq(start.actor, PULLED)
        pos = bisect_right(seq, start.row, key=lambda w: w.row)
        return seq[pos] if pos < len(seq) else None

    def lift(self, start):
        item, actor, t = start.value, start.actor, start.time_ms
        if (not item or self.paths.get(actor) != PASSIVE or not self.live(actor, t)
                or not self.live(item, t) or not self.actors.at(item, start.clock())
                or not self.actors.at(actor, start.clock())
                or _one(self.pulling.get((item, t), ())) != start
                or self.single(actor, PULLED, t) != start):
            return None
        if item in self.guns:
            kind = "gun"
        elif self.paths.get(item) == SPIKE:
            kind = "spike"
        else:
            return None
        prev = _prior(self.seq(actor, PULLED), start.row)
        if prev and prev.value != 0:
            return None
        roles = [_prior(self.seq(actor, key), start.row) for key in (OWNER, SOURCE, CREATOR)]
        body = _value(roles[0])
        if not body or any(not w or w.value != body or w.packet_id > start.packet_id or w.time_ms > t
                           for w in roles):
            return None
        link = self.roster.body(body, start.clock(), start.row)
        if not link:
            return None
        player = link["player_state_net_guid"]

        def earlier(key):
            w = self.single(actor, key, t)
            if (w and w.packet_id == start.packet_id and w.row < start.row
                    and w.component == start.component and (key != START or w.value is not None)):
                return w
            return None

        clear = self.next_pulled(start)
        if (clear and (clear.value != 0 or clear.time_ms < t or clear.packet_id < start.packet_id
                       or not self.actors.at(actor, clear.clock()))):
            clear = None
        pickup = None
        if clear:
            call = _one(self.picked.get((item, clear.time_ms), ()))
            if (call and call.first.actor == body and call.player == player and call.first.row > start.row
                    and call.first.packet_id >= start.packet_id and self.actors.at(item, call.first.clock())):
                pickup = call
        end = self.close(item)
        return Lift(self.generation(actor), self.generation(item), kind, body, player,
                    *roles, start, earlier(START), earlier(USABLE), clear, pickup,
                    end and end["time_ms"], end and end["physical_row_ordinal"])

    def pull(self, item, ground, end, relaunch=None, *, terminal=False):
        t = ground.closed_ms
        if t is None or t >= end or _value(self.single(item.guid, ATTACH, t)) != 0:
            return None
        start = _one(self.pulling.get((item.guid, t), ()))
        lift = start and self.lift(start)
        if (not lift or lift.kind != "gun" or lift.item != item
                or self.next_pulled(start) != lift.clear):
            return None
        clear = lift.clear
        if relaunch:
            if (not clear or clear.time_ms < end
                    or relaunch.closed_ms is not None and clear.time_ms >= relaunch.closed_ms
                    or _value(_at(self.seq(item.guid, ATTACH), end, before=True)) != 0):
                return None
        elif clear and clear.time_ms != end:
            # A terminal item can close before the passive clears its pointer.
            if not terminal or lift.closed_ms != end or clear.time_ms < end:
                return None
        closed = self.close(start.actor)
        ended = end if clear or closed and closed["time_ms"] == end else None
        return Pull(item, lift.ability, ground.actor, lift.body, lift.player,
                    start, lift.origin, lift.target, clear, None, ended, relaunch and relaunch.actor)

    def relation(self, prior, holder, at):
        if prior == holder:
            return "self"
        team = self.roster.teams.player_code
        a, b = team(prior, at.clock()), team(holder, at.clock())
        return ("ally" if a["code"] == b["code"] else "enemy") if a and b else None


def _hand(holder, item):
    value = _value(holder.hand)
    return None if value is None else value == item


def _death_links(deaths, releases):
    """Both directions must be unique before testing the physical health clock."""
    index, reverse = defaultdict(list), Counter()
    for release in releases:
        for death in deaths:
            if (death.pawn == release.sender.body and death.victim == release.sender.player
                    and death.event_ms is not None and death.event_row is not None
                    and 0 <= release.owner.time_ms - death.event_ms <= 50):
                index[release.owner.row].append(death)
                reverse[death.event_row] += 1
    return {r.owner.row: d for r in releases if (d := _one(index[r.owner.row]))
            and reverse[d.event_row] == 1 and d.time_ms == r.owner.time_ms and d.fatal_health}


def _kind(book, actor):
    if actor == 0:
        return "zero"
    path = book.paths.get(actor)
    return "body" if path in DIRECT else PROXY.get(path, "unknown")


def _release(book, item, w, sender, after):
    actor, t = item.guid, w.time_ms
    block = book.single(actor, RESTRICT, t)
    slot = book.departure(sender, w)
    if (not slot or not block
            or block.value != sender.body or block.packet_id != w.packet_id or block.row <= w.row):
        return None
    notes = tuple(v for v in book.inputs if v.body == sender.body and v.player == sender.player and (
        v.button and abs(v.time_ms - t) <= 50 or v.item == actor and v.time_ms == t))
    return Release(item, w, sender, book.phase(t), after, block, slot, _hand(sender, actor), None, notes)


def _storage(book, item, w, sender):
    actor, t = item.guid, w.time_ms
    marker, flag = (book.single(actor, name, t) for name in (STORE, PERSIST))
    out = book.slot(sender.body, sender.slot.index, t)
    if _value(marker) is True and _value(flag) is True and book.phase(t) == 2:
        if not (out and out.contents.value == 0 and out.contents.time_ms == t
                and out.binding == sender.slot.binding and _one(book.departures.get((actor, t), ())) == out):
            out = None
        return Storage(item, w, marker, flag, sender, None, None, None, departure=out)
    return None


def _pickup_proof(book, item, owner, holder, release, proxies, pull):
    t, actor = owner.time_ms, item.guid
    pickup = _one(book.picked.get((actor, t), ()))
    source, attach = (book.single(actor, key, t) for key in (SOURCE, ATTACH))
    if (not pickup or not release or pickup.first.actor != holder.body or pickup.player != holder.player
            or pickup.last_row >= min(owner.row, holder.slot.contents.row)
            or _value(source) != holder.body or _value(attach) != holder.body):
        return None
    if pull and (pull.body != holder.body or pull.player != holder.player or pull.clear is None):
        return None
    route = ("pull" if pull else "direct" if not proxies else "air" if proxies[-1].kind == "flight"
             else "reland" if len(proxies) > 2 else "ground")
    if pull:
        pull = replace(pull, receipt_row=pickup.first.row)
    old = book.slot(holder.body, holder.slot.index, t, before=True)
    prior = old.contents.value if old and old.contents.value in book.guns else None
    relation = book.relation(release.sender.player, holder.player, pickup.first)
    revived = tuple(i for i in book.raised.get(holder.body, ()) if release.owner.row < i < pickup.first.row)
    seq = book.seq(holder.body, EQUIP)
    if not _at(seq, t + 50):
        seq = book.seq(holder.body, LEGACY_EQUIP)
    begin = bisect_left(seq, t, key=lambda w: w.time_ms)
    stop = bisect_right(seq, t + 50, lo=begin, key=lambda w: w.time_ms)
    equip = next((w for w in seq[begin:stop] if w.value == actor), None)
    same = prior is not None and book.guns[prior][2] == book.guns[actor][2]
    return Receipt(item, route, release, pickup, holder, owner, source, attach, tuple(proxies), pull,
                   book.phase(t), relation, prior, "none", same, 0, _hand(holder, actor), equip,
                   _at(book.seq(actor, RESTRICT), t), revived)


def _terminal(book, item, kind, first, purchase, has_release):
    close = book.close(item)
    if not close:
        return Terminal(kind, None, None, None, False, None, None)
    ms = close["time_ms"]
    phase = book.phase(ms)
    buy = bool(kind == "body" and not has_release and phase == 3 and first
               and book.phase(first.time_ms) == 3 and book.number(first.time_ms) == book.number(ms))
    money = purchase and _one(book.net.get((purchase.buyer, ms), ()))
    debit = purchase and purchase.net
    reversal = bool(debit.delta < 0 and money.delta == -debit.delta) if money and debit else None
    return Terminal(kind, close["physical_row_ordinal"], ms, phase, buy, money, reversal)


class _Track:
    """One item generation. A failed transition cuts the chain until new evidence."""

    def __init__(self, book, actor):
        self.book, self.actor = book, actor
        self.item, self.history = book.generation(actor), book.seq(actor, OWNER)
        self.edges, self.intervals, self.proxies = [], [], []
        self.receipts, self.releases, self.pulls, self.storage = [], [], [], []
        self.previous = self.holder = self.proxy = self.release = self.stored = None
        self.kind = "unseen"
        self.origin = self.purchase = None

    def interval(self, end, row, pull):
        previous = self.previous
        if not previous:
            return
        proxy, kind = self.proxy, self.kind
        if proxy and proxy.closed_ms is not None and (end is None or proxy.closed_ms < end):
            self.intervals.append(Interval(self.item, kind, previous.time_ms, proxy.closed_ms,
                                           previous.row, proxy.close_row, None, proxy))
            self.intervals.append(Interval(self.item, "pull" if pull else "unknown",
                                           proxy.closed_ms, end, pull.start.row if pull else proxy.close_row,
                                           row, None, None))
        else:
            start = previous
            if self.holder and self.holder.slot.contents.time_ms > previous.time_ms:
                start = self.holder.slot.contents
                self.intervals.append(Interval(self.item, "unknown", previous.time_ms, start.time_ms,
                                               previous.row, start.row, None, None))
            self.intervals.append(Interval(self.item, kind, start.time_ms, end,
                                           start.row, row, self.holder, proxy))

    def check_sender(self, w, after, errors):
        b, a, t = self.book, self.actor, w.time_ms
        body = self.previous.value
        sender = b.holder(a, body, t, before=True)
        if (not sender or not self.holder or sender.player != self.holder.player
                or any(_value(_at(b.seq(a, key), t, before=True)) != body for key in (SOURCE, ATTACH))):
            errors.append("sender")
            return
        if after == "zero":
            if _value(b.single(a, SOURCE, t)) != 0:
                errors.append("clear")
            elif (storage := _storage(b, self.item, w, sender)):
                self.stored = storage
                self.storage.append(storage)
            return
        self.proxies.clear()
        self.release = _release(b, self.item, w, sender, after)
        if not self.release or w.value == body:
            errors.append("release")

    def check_proxy(self, w, after, errors):
        b, a, t = self.book, self.actor, w.time_ms
        proxy = b.proxy(a, after, w)
        if not proxy or not self.release:
            errors.append("proxy")
            return None
        if (any(p.actor == proxy.actor for p in self.proxies)
                or _value(b.single(a, ATTACH, t)) != w.value
                or _value(_at(b.seq(a, SOURCE), t)) != 0
                or self.kind == "body" and _value(b.single(a, SOURCE, t)) != 0):
            errors.append("proxy_links")
        if after == "flight" and self.kind == "ground":
            call = _one(b.picked.get((a, t), ()))
            block = b.single(a, RESTRICT, t)
            if (call and call.player and call.last_row < w.row and block and block.value == call.first.actor
                    and block.row > w.row and block.packet_id == w.packet_id):
                proxy = proxy._replace(relaunch_call=call)
        if after == "ground":
            call = self.proxy and self.proxy.relaunch_call
            expected = self.release.sender.body if len(self.proxies) == 1 else call and call.first.actor
            if (_value(proxy.last_owner) != expected
                    or expected is None and b.seq(w.value, "LastOwner")):
                errors.append("last_owner")
        return proxy

    def check_body(self, w, pull, errors):
        b, a, t = self.book, self.actor, w.time_ms
        holder = b.holder(a, w.value, t)
        if holder is None and self.kind != "zero":
            holder = b.late_holder(a, w)
        if (not holder or _value(b.single(a, SOURCE, t)) != w.value
                or _value(_at(b.seq(a, ATTACH), t)) != w.value):
            errors.append("holder")
            return None
        if self.kind == "unseen":
            if b.actors.opens[a]["time_ms"] != t:
                errors.append("origin")
            elif not errors:
                self.origin = holder
                self.purchase = b.purchase(a, w, holder)
        elif self.kind == "zero":
            if (not self.stored or _value(b.single(a, PERSIST, t)) is not False or b.phase(t) != 3
                    or self.stored.previous.player != holder.player):
                errors.append("return")
            elif not errors:
                rounds = b.number(t) - b.number(self.stored.start.time_ms)
                self.storage[-1] = self.stored._replace(end=w, returned=holder, rounds_later=rounds)
                self.stored = None
        else:
            receipt = _pickup_proof(b, self.item, w, holder, self.release, self.proxies, pull)
            if not receipt:
                errors.append("receipt")
            elif not errors:
                self.receipts.append(receipt)
                if pull:
                    self.pulls[-1] = receipt.pull
        return holder

    def advance(self, w):
        b, a, t = self.book, self.actor, w.time_ms
        before, after = self.kind, _kind(b, w.value)
        valid = {"body": ("zero", "flight", "body"), "ground": ("flight", "body"),
                 "flight": ("ground", "body"), "zero": ("body",), "unseen": ("body",)}
        errors = []
        if after not in valid.get(before, ()):
            errors.append("transition")
        if (b.single(a, OWNER, t) != w or not b.live(a, t)
                or self.previous and self.previous.time_ms >= t):
            errors.append("lifetime")
        holder = proxy = pull = None
        if before == "body":
            self.check_sender(w, after, errors)
        if after in ("flight", "ground"):
            proxy = self.check_proxy(w, after, errors)
        if self.proxy and self.proxy.closed_ms != t:
            if before == "ground" and (after == "body" or proxy and not errors):
                pull = b.pull(self.item, self.proxy, t, proxy)
            if not pull:
                errors.append("proxy_close")
            else:
                self.pulls.append(pull)
        if after == "body":
            holder = self.check_body(w, pull, errors)
        self.edges.append(Edge(self.item, w, self.previous, before, after, holder, proxy, tuple(errors)))
        self.interval(t, w.row, pull)
        self.previous = w
        if errors:
            self.kind = "unknown"
            self.holder = self.proxy = self.release = self.stored = None
            self.proxies.clear()
            return
        if before == "body" and after != "zero":
            self.releases.append(self.release)
        if proxy:
            self.proxies.append(proxy)
        if after == "body":
            self.proxies.clear()
            self.release = None
        self.holder, self.proxy, self.kind = holder, proxy, after

    def finish(self):
        for w in self.history:
            self.advance(w)
        b, a = self.book, self.actor
        first = self.history[0] if self.history else None
        terminal = _terminal(b, a, self.kind, first, self.purchase, bool(self.releases))
        pull = None
        if self.kind == "ground":
            end = terminal.time_ms if terminal.time_ms is not None else 1 << 32
            pull = b.pull(self.item, self.proxy, end, terminal=True)
            if pull:
                self.pulls.append(pull)
        self.interval(terminal.time_ms, terminal.close_row, pull)
        keys = GUN_FIELDS | PURCHASE_FIELDS | {STORE}
        writes = tuple(sorted((w for k in keys for w in b.seq(a, k)), key=lambda w: w.row))
        return Item(self.item, b.guns[a][0], b.slots[a], self.origin, self.purchase, tuple(self.edges),
                    tuple(self.intervals), terminal, writes)


def _replacement(book, receipt, by_item):
    actor, t = receipt.previous_item, receipt.owner.time_ms
    if actor is None:
        return "none"
    if (release := by_item.get((actor, t))) and release.sender.body == receipt.holder.body:
        return "explicit" if receipt.pickup.dropped is True else "unmarked"
    close = book.close(actor)
    if close and close["time_ms"] == t and book.phase(t) == 3:
        return "old_close"
    return "unconfirmed"


def _assemble(book, deaths):
    items, decoys, drops, pickups, storage, pulls = [], [], [], [], [], []
    ground = defaultdict(list)
    for actor, (weapon, _, _) in book.guns.items():
        seq = book.seq(actor, OWNER)
        if seq and book.paths.get(seq[0].value) == DECOY:
            decoys.append(book.generation(actor))
            continue
        track = _Track(book, actor)
        item = track.finish()
        items.append(item)
        drops.extend(track.releases)
        pickups.extend(track.receipts)
        storage.extend(track.storage)
        pulls.extend(track.pulls)
        ground[weapon].extend(s for s in item.intervals if s.kind == "ground")
    death = _death_links(deaths, drops) if deaths is not None else {}
    releases = tuple(replace(r, death_event=d.event_row, death_ms=d.event_ms, hit_row=d.hit_row)
                     if (d := death.get(r.owner.row)) else r
                     for r in sorted(drops, key=lambda r: r.owner.row))
    if deaths is not None:
        for index, cycle in enumerate(storage):
            body = cycle.previous.body
            prior = max((d for d in deaths if d.pawn == body and d.time_ms < cycle.start.time_ms
                         and d.victim == cycle.previous.player and d.event_row is not None
                         and book.number(d.time_ms) == book.number(cycle.start.time_ms)),
                        key=lambda d: d.hit_row, default=None)
            if prior:
                rows = book.raised.get(body, ())
                revival = tuple(row for row in rows if prior.hit_row < row < cycle.start.row)
                storage[index] = cycle._replace(prior_death=prior.event_row, revival_rows=revival)
    index = {(r.item.guid, r.owner.time_ms): r for r in releases}
    receipts = []
    for receipt in sorted(pickups, key=lambda r: r.pickup.first.row):
        item, ms = receipt.item.guid, receipt.owner.time_ms
        other = sum(s.item.guid != item and s.start_ms < ms and (s.end_ms is None or ms <= s.end_ms)
                    for s in ground[book.guns[item][0]])
        release = index[item, receipt.release.owner.time_ms]
        receipts.append(replace(receipt, release=release, same_class_ground=other,
                                replacement=_replacement(book, receipt, index)))

    def fields(keys):
        return tuple(sorted((w for (_, key), seq in book.writes.items() if key in keys
                             for w in seq), key=lambda w: w.row))

    pulled = fields({PULLED})
    lifts = tuple(lift for w in pulled if (lift := book.lift(w)) is not None)
    return History(tuple(items), tuple(book.pickups), releases, tuple(receipts), tuple(storage),
                   tuple(pulls), book.inputs, tuple(sorted(book.refused)), tuple(decoys),
                   sum(p.first.value in book.guns for p in book.pickups),
                   sum(map(len, book.positive.values())), sum(map(len, book.departures.values())),
                   book.input_calls, book.input_calls is not None, deaths is not None,
                   fields({USABLE}), fields({EQUIP, LEGACY_EQUIP}), pulled,
                   tuple(w for w in fields({START}) if w.value is not None), lifts)


def build(directory: Path | str, *, with_inputs=True, with_combat=True) -> History:
    """Inspect primary and sidearm custody on the main stream of one export.

    Physical edges do not depend on the optional input or death joins. The
    input_checked and combat_checked fields distinguish omission from absence.
    """
    directory = Path(directory)
    manifest = load_manifest(directory)
    book = _Book(combat_stream.roster(directory, manifest))
    book.read(directory, manifest, with_inputs)
    deaths = combat_evidence.build(directory).deaths if with_combat else None
    return _assemble(book, deaths)
