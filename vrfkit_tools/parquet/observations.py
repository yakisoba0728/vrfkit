"""Single projected scan of the match scalar, RPC, voting and disposition streams."""
from __future__ import annotations

import math
from collections import Counter, defaultdict
from functools import lru_cache

from ..wire import (FIELDS, InputError, indexed_member, optional_scalar, owner_reference, require_field_keys,
                    require_u32_keys, valid_window)
from . import gun_requests, match_results, match_votes, player_info
from .packet_changes import Sample, UNTYPED
from .player_identity import GAME, PLAYER_STATE_GROUPS
from .reader import Export, match_labels, text_mask

INVENTORY = ("CurrentEquippable", "NewCurrentEquippable")
PURCHASE = ("PurchasingPlayerState", "Purchaseable", "PurchasableTransactionSource")
LOADOUT = ("LoadoutValue", "AverageLoadoutValue")
COMPONENTS = {"CurrentState": "EquippableStateMachineComponent", "AuthResourceAmount": "AmmoComponent",
              "Money": "MoneyManagementComponent", **dict.fromkeys(INVENTORY, "AresInventory"),
              **dict.fromkeys(PURCHASE, "PurchasedItemComponent")}
ACTORS = {"DefuseProgress": ("TimedBomb_C", "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"),
          "Owner": ("OwnerExclusivePlayerInfo", *PLAYER_STATE_GROUPS), **dict.fromkeys(LOADOUT, ("BaseTeamState",))}
SHOT = "ReplayPlayContinuousEffectAtLocation.EffectID"
WEAPON = "MulticastPlayContinuousEffectFromClient.EffectID"
KINDS = {"DefuseProgress": "float", PURCHASE[2]: "enum", SHOT: "i64", WEAPON: "i64",
         **dict.fromkeys(("CurrentState", *INVENTORY, *PURCHASE[:2]), "ref")}
FIELDS_OF_INTEREST = (*COMPONENTS, *ACTORS, SHOT, WEAPON, player_info.FIELD, "SpawnedCharacter", "PlayerState",
                      *match_results.ROOTS, *match_votes.CLOCKS)
ROUND_MONEY = ("StartOfRoundMoney", "EndOfRoundMoney")
AMBIGUITIES = ("ammo", "inventory", "reload", "defuse", "round_balance", "team_loadout",
               "money", "purchased_item", "owner_info", "player_owner")
COORDS = ("time_ms", "packet_id", "actor_net_guid")
REQUIRED = (*COORDS, "object_net_guid", "group_path", "field_name", "value_i64", "value_f64")


def event_times(source):
    result = {key: [] for key in ("roundStarted", "spikeDefused", "switchTeams")}
    for i, row in source.events(result, columns=("group", "time1")):
        require_u32_keys(i, row, "events", "time1")
        result[row["group"]].append(row["time1"])
    for stamps in result.values():
        stamps.sort()
    return result


def actor_closes(source):
    if not source.has("actors"):
        return None
    result = defaultdict(list)
    for i, row in source.records("actors", (*COORDS, "event"), select=match_labels("event", ("close",))):
        require_u32_keys(i, row, "actors", *COORDS)
        result[row["actor_net_guid"]].append((row["time_ms"], row["packet_id"]))
    for positions in result.values():
        positions.sort()
    return result


def candidates(source):
    import pyarrow.compute as pc

    def array_value(batch):
        pattern = (r"^(RoundInfos\[.*\]\.(StartOfRoundMoney|EndOfRoundMoney)"
                   r"|TeamEconomy\[.*\]\.(LoadoutValue|AverageLoadoutValue))$")
        return text_mask(batch, "field_name", pc.match_substring_regex, pattern)

    groups = (gun_requests.CACHE, gun_requests.TEAM, *match_votes.GROUPS)
    defaults = dict.fromkeys(FIELDS)
    for i, row in source.fields(FIELDS_OF_INTEREST, prefixes=(match_results.ARRAY,), groups=groups,
                                required=REQUIRED, mask=array_value):
        require_field_keys(i, row)
        yield i, defaults | row


@lru_cache(maxsize=4096)
def route(path, name):
    short = path.removeprefix("/Script/ShooterGame.")
    if "/" not in short:
        path = short
    if name in COMPONENTS:
        accepted = path == COMPONENTS[name]
    elif name in ACTORS:
        accepted = path in ACTORS[name]
    elif name == SHOT:
        accepted = path == "ReplayEffectComponent_ClassNetCache"
    elif name == WEAPON:
        accepted = path.startswith("/Game/Equippables/Guns/") and path.endswith("_ClassNetCache")
    else:
        root = name.partition("[")[0]
        slot, key = indexed_member(name, root)
        if (root == "RoundInfos" and path == "OwnerExclusivePlayerInfo") or (root == "TeamEconomy" and path in GAME):
            return path, key, slot
        return None
    return (path, name, None) if accepted else None


def scalar(row, name, slot):
    if name == "Owner":
        return owner_reference(row)
    if slot is not None and row["raw_bits"] is not None:
        if not valid_window(row["raw_bits"], row["bit_count"], 0):
            raise InputError(f"unexpected raw bits on {name} child")
        row = dict(row, raw_bits=None)
    kind = KINDS.get(name, "int")
    optional_scalar(row, kind, allow_double=True)
    return row["value_f64" if kind == "float" else "value_i64"]


class Streams:
    def __init__(self, source: Export, registry):
        self.magazine, self.inventory, self.states = defaultdict(list), defaultdict(list), defaultdict(list)
        self.money, self.defuse, self.balances = defaultdict(list), defaultdict(list), defaultdict(list)
        self.balance_rows, self.state_paths = {}, {}
        self.links, self.requests, self.results, self.votes = [], [], [], []
        self.teams, self.purchases = defaultdict(list), defaultdict(list)
        self.controllers, self.owners = defaultdict(list), defaultdict(list)
        self.shots, self.weapons = [], defaultdict(list)
        self.nonfinite = self.missing = 0
        self.untyped = dict.fromkeys((*COMPONENTS, *ACTORS, *ROUND_MONEY, SHOT, WEAPON), 0)
        self.ambiguous = Counter(dict.fromkeys(AMBIGUITIES, 0))
        components = {}
        for i, row in candidates(source):
            if self._special(i, row):
                continue
            selection = route(row["group_path"] or "", row["field_name"])
            if selection is None:
                continue
            path, name, slot = selection
            actor, obj = row["actor_net_guid"], row["object_net_guid"]
            if name in COMPONENTS:
                if not obj:
                    self.missing += 1
                    continue
                if components.setdefault(obj, actor) != actor:
                    raise InputError("conflicting actor for component")
                if name == "AuthResourceAmount" and registry.get(obj, (None,))[0] != "MagazineAmmo":
                    continue
            elif obj and name != SHOT:
                raise InputError(f"{name} requires an actor property")
            self._add(i, row, path, name, slot, actor, obj)
        self.shots.sort()
        for stamps in self.weapons.values():
            stamps.sort()

    def _special(self, i, row):
        path, key = row["group_path"], row["field_name"] or ""
        if key in match_results.TERMINAL or key.startswith(match_results.ARRAY):
            self.results.append((i, row))
            return True
        if path in match_votes.GROUPS or key in match_votes.CLOCKS:
            self.votes.append((i, row))
            return True
        if path == gun_requests.TEAM:
            self.votes.append((i, row))
        if gun_requests.relevant(row):
            self.requests.append((i, row))
        if key == player_info.FIELD and path in PLAYER_STATE_GROUPS:
            self.links.append((i, row))
        return path in (gun_requests.TEAM, gun_requests.CACHE) or key in ("SpawnedCharacter", "PlayerState", player_info.FIELD)

    def _add(self, i, row, path, name, slot, actor, obj):
        value = scalar(row, name, slot)
        time, packet = row["time_ms"], row["packet_id"]
        self.untyped[name] += value is None
        if value is None and (name in INVENTORY or name == "CurrentState"):
            value = UNTYPED
        if name == "DefuseProgress" and value is not None and not math.isfinite(value):
            self.nonfinite += 1
            value = None
        sample = Sample(time, packet, i, value)
        if name in INVENTORY:
            self.inventory[obj, actor, name].append(sample)
        elif name == "CurrentState":
            self.states[obj].append(sample)
        elif name == "AuthResourceAmount":
            self.magazine[obj].append(sample)
        elif name == "Money":
            self.money[obj].append(sample)
        elif name == "DefuseProgress":
            self.defuse[actor].append(sample)
        elif name == "Owner":
            if path == "OwnerExclusivePlayerInfo":
                self.owners[actor].append(sample)
            else:
                if self.state_paths.setdefault(actor, path) != path:
                    raise InputError("conflicting player state classes")
                self.controllers[actor].append(sample)
        elif name in LOADOUT:
            origin = "BaseTeamState" if slot is None else "BombGameState.TeamEconomy"
            self.teams[actor, origin, slot, time, packet, name].append(value)
        elif name in PURCHASE:
            self.purchases[actor, obj].append((time, packet, i, name, value))
        elif name == SHOT:
            self.shots.append(time)
        elif name == WEAPON:
            self.weapons[actor].append(time)
        else:
            self.balances[actor, slot, name].append(sample)
            self.balance_rows.setdefault((actor, slot, time, packet), (i, row))
