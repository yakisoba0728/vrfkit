"""Reconcile projected round records and independent owner and PlayerInfo routes."""
from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass, field

from ..core.economy_projection import check_array
from ..wire import (PROPERTY_COLUMNS, InputError, indexed_member, optional_scalar,
                    owner_reference, parse_array, remember_component, require_field_keys)
from . import player_info
from .player_identity import PLAYER_STATE_GROUPS, player_bodies

INFO = player_info.GROUP
MONEY = "/Script/ShooterGame.MoneyManagementComponent"
PURCHASED = "/Script/ShooterGame.PurchasedItemComponent"
ARRAY = "RoundInfos"
BEFORE = "EndOfRoundBeforeRewardsMoney"
START = {"StartOfRoundMoney": "round_infos_start_money", "StartOfRoundLoadoutValue": "round_infos_start_loadout_value"}
MEMBERS = ("RoundNumber", *START, "EndOfRoundMoney", "EndOfRoundLoadoutValue")
BALANCES = ("Money", "StartOfRoundMoney", "TotalMoneyGranted")
PURCHASE = {"Purchaseable": "ref", "PurchasingPlayerState": "ref", "PurchasableTransactionSource": "enum",
            "bIsCurrentSessionPurchase": "bool"}
ROWS = (ARRAY, "Owner", BEFORE, player_info.FIELD, "SpawnedCharacter", *BALANCES, *PURCHASE)
COUNTS = (
    *("RoundInfos " + label for label in (
        "child rows", "child rows without a value", "raw windows", "windows from child rows",
        "windows decoded from bits", "windows with both (agreeing)", "windows with both (disagreeing)",
        "windows that did not decode", "actors whose controller names two players", "actors with more than one owner",
        "actors sharing a player with another info actor", "actors without a player",
        "elements without a controller match", "elements recovered by PlayerInfo", "elements with both player links",
        "elements with conflicting player links", "elements without a current player")),
    "ambiguous Owner updates", "untyped Owner updates", "before rewards rows without a time",
    "money component rows", "money component rows without a value", "money rows without a time")


def decode_round_infos(raw, size, members):
    updates = {}
    for i, h, width, payload in parse_array(raw, size, allowed=members, canonical=True).leaves:
        key = i, members[h]
        if width != 32 or key in updates:
            raise InputError("invalid or duplicate RoundInfos update")
        updates[key] = int.from_bytes(payload, "little", signed=True)
    return updates


@dataclass(slots=True)
class Window:
    ordinal: int
    row: dict
    children: dict = field(default_factory=dict)
    raw: list = field(default_factory=list)

    def add(self, row, counts):
        if row["field_name"] == ARRAY:
            check_array(row, "RoundInfos projection")
            self.raw.append((row["raw_bits"], row["bit_count"]))
            counts["RoundInfos raw windows"] += 1
        else:
            optional_scalar(row, "int")
            key = indexed_member(row["field_name"], ARRAY)
            if key in self.children or key[1] not in MEMBERS:
                raise InputError("unknown or repeated RoundInfos child")
            self.children[key] = row["value_i64"]
            counts["RoundInfos child rows"] += 1
            counts["RoundInfos child rows without a value"] += row["value_i64"] is None

    def changes(self, members, counts):
        by_bits = {}
        try:
            for raw, size in self.raw:
                part = decode_round_infos(raw, size, members)
                if part.keys() & by_bits.keys():
                    raise InputError("repeated RoundInfos write")
                by_bits.update(part)
        except InputError:
            by_bits = None
            counts["RoundInfos windows that did not decode"] += 1
        if self.children:
            counts["RoundInfos windows from child rows"] += 1
            if self.raw:
                if by_bits != self.children:
                    counts["RoundInfos windows with both (disagreeing)"] += 1
                    raise InputError("RoundInfos raw and projected writes disagree")
                counts["RoundInfos windows with both (agreeing)"] += 1
            return self.children
        if by_bits is not None:
            counts["RoundInfos windows decoded from bits"] += 1
        return by_bits or {}


def _clock(row):
    point = row["time_ms"], row["packet_id"]
    if None in point:
        raise InputError("missing RoundInfos or Owner coordinate")
    return point


class Ownership:
    def __init__(self):
        self.owners = defaultdict(set)
        self.first = {}

    def observe(self, row, counts):
        actor, path = row["actor_net_guid"], row["group_path"]
        owner = owner_reference(row)
        if path == INFO or path in PLAYER_STATE_GROUPS:
            self.owners[_clock(row), path != INFO, actor].add(owner)
            counts["untyped Owner updates"] += owner is None
        else:
            self.first.setdefault(actor, owner)

    def candidates(self, positions, counts):
        events = sorted(self.owners.items())
        owners = defaultdict(set)
        for (_, player, actor), values in events:
            counts["ambiguous Owner updates"] += len(values) > 1
            if not player:
                owners[actor].update(filter(None, values))
        counts["RoundInfos actors with more than one owner"] = sum(len(v) > 1 for v in owners.values())
        active, index = {}, defaultdict(set)
        candidates = defaultdict(set)
        shared, multiple = set(), set()
        head = 0
        for point, key in sorted((p, k) for k, changes in positions.items() for p in changes):
            while head < len(events) and events[head][0][0] <= point:
                (_, side, actor), values = events[head]
                for prior in active.get((side, actor), ()):
                    index[side, prior].discard(actor)
                active[side, actor] = values
                for owner in values:
                    if owner:
                        index[side, owner].add(actor)
                head += 1
            info = key[0]
            current = active.get((False, info), ())
            linked = {state for owner in current for state in index[True, owner]}
            candidates[key].update(linked)
            if len(linked) > 1:
                multiple.add(info)
            if len(current) == len(linked) == 1:
                controller, = current
                state, = linked
                if len(index[False, controller]) > 1:
                    shared.add(info)
                elif len(active[True, state]) == 1:
                    continue
            # A missing or ambiguous update precludes a controller-only join.
            candidates[key].add(None)
        counts["RoundInfos actors whose controller names two players"] = len(multiple)
        counts["RoundInfos actors sharing a player with another info actor"] = len(shared)
        return candidates


class Evidence:
    def __init__(self, source, counts):
        self.owners = Ownership()
        self.purchases = {}
        self.money, self.before = defaultdict(list), defaultdict(list)
        self.windows = {}
        components, pending, bodies = {}, [], []
        columns = (*PROPERTY_COLUMNS, *player_info.EXTRAS)
        defaults = dict.fromkeys(player_info.EXTRAS)
        for i, item in source.fields(ROWS, prefixes=(ARRAY + "[",), columns=columns, required=PROPERTY_COLUMNS):
            row = defaults | item
            name, actor, path = row["field_name"], row["actor_net_guid"], row["group_path"]
            if name == "SpawnedCharacter":
                bodies.append(row)
                continue
            require_field_keys(i, row, optional_clocks=True)
            time, packet = row["time_ms"], row["packet_id"]
            if name == player_info.FIELD and path in PLAYER_STATE_GROUPS:
                pending.append((i, row))
            elif name == "Owner" or path == INFO:
                if row["object_net_guid"] is not None:
                    raise InputError("unexpected component on actor property")
                if name == "Owner":
                    self.owners.observe(row, counts)
                elif name == BEFORE:
                    optional_scalar(row, "int")
                    if time is None:
                        counts["before rewards rows without a time"] += 1
                    else:
                        self.before[actor].append((time, packet, row["value_i64"]))
                elif name == ARRAY or name.startswith(ARRAY + "["):
                    key = actor, _clock(row)
                    self.windows.setdefault(key, Window(i, row)).add(row, counts)
            elif path == MONEY and name in BALANCES:
                remember_component(components, row)
                optional_scalar(row, "int")
                counts["money component rows"] += 1
                counts["money component rows without a value"] += row["value_i64"] is None
                if time is None:
                    counts["money rows without a time"] += 1
                else:
                    self.money[actor].append((time, packet, name, row["value_i64"]))
            elif path == PURCHASED and name in PURCHASE:
                remember_component(components, row)
                optional_scalar(row, PURCHASE[name])
                data = self.purchases.setdefault(actor, dict(time_ms=time, component=row["object_net_guid"]))
                value = row["value_bool" if PURCHASE[name] == "bool" else "value_i64"]
                if data["component"] != row["object_net_guid"] or data.setdefault(name, value) != value:
                    raise InputError("conflicting purchase evidence")
        self.bindings = player_info.Bindings.read(source, pending)
        self.bodies = player_bodies(source.info, bodies).subjects

    def snapshots(self, members, subjects, counts):
        values, positions = defaultdict(dict), defaultdict(list)
        for (actor, clock), window in sorted(self.windows.items()):
            for (index, name), value in window.changes(members, counts).items():
                values[actor, index][name] = value
                history = positions[actor, index]
                if not history or history[-1] != clock:
                    history.append(clock)
        witnesses = self.owners.candidates(positions, counts)
        missing = set()
        for key in sorted(values):
            actor, index = key
            matches = []
            for clock in positions[key]:
                window = self.windows[actor, clock]
                matches.append(self.bindings.prior(window.ordinal, window.row))
            possible = witnesses[key]
            player = next(iter(possible)) if len(possible) == 1 else None
            if player not in subjects:
                player = None
            counts["RoundInfos elements without a controller match"] += player is None
            link = player_info.reconcile(player, matches, witnesses=possible - {None})
            counts["RoundInfos elements with conflicting player links"] += link.source == "conflict"
            counts["RoundInfos elements with both player links"] += link.source == "both"
            if link.player in subjects:
                counts["RoundInfos elements recovered by PlayerInfo"] += link.source == "player_info"
            else:
                missing.add(actor)
                counts["RoundInfos elements without a current player"] += 1
            yield actor, index, values[key], link
        counts["RoundInfos actors without a player"] = len(missing)
