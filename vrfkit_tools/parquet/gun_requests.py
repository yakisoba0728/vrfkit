"""Corroborate a request cycle with a later purchase, independently of same-tick debit evidence."""
from __future__ import annotations

from collections import Counter, defaultdict
from typing import NamedTuple

from ..wire import WireError, check_typed_column, same_coordinates
from .export_scan import SAMPLED_29
from .hold_interactions import SPAWN
from .inventory_slots import actor_ref, row_reference
from .movement_evidence import Actors
from .parameters import parameters, scalar, small, split_calls
from .player_identity import PLAYER_STATE_GROUPS
from .reader import Export
from .replication_schema import main_declarations
from .roster import Roster
from .team_state import TEAM

GROUP = "/Script/ShooterGame.GunRequestComponent"
CACHE = GROUP + "_ClassNetCache"
MONEY = "/Script/ShooterGame.MoneyManagementComponent"
PURCHASE = "/Script/ShooterGame.PurchasedItemComponent"
CANCEL, FULFILL, MAKE = (f"NetMulticast{action}GunRequest" for action in ("Cancel", "Fulfill", "Make"))
ROUTES = dict(enumerate(((CANCEL, 4271824674), (FULFILL, 1564672233), (MAKE, 1542813171))))
HEADS = {fn + ".RequestedGun" for fn, _ in ROUTES.values()}
ARGS = {0: ("RequestedGun", 2534735593), 1: ("RequestState", 2305320373)}
BUYER, ASSET = "PurchasingPlayerState", "Purchaseable"
PROPERTIES = {"Money": (MONEY, 2, 2437143533), BUYER: (PURCHASE, 4, 1171100612), ASSET: (PURCHASE, 2, 1335589074)}
PURCHASE_NAMES = {"Owner", BUYER, ASSET}
COUNTS = """
make cancel fulfill rejected_calls make_replaced cancelled_without_make fulfilled_without_cancel superseded_request
pending_at_end live_at_end payer_equals_recipient foreign_team unknown_team no_body no_debit ambiguous_purchase
used_purchase exact_purchase no_purchase
""".split()


def relevant(row):
    group, name = row["group_path"], row["field_name"]
    return (group in (CACHE, TEAM) or group in PLAYER_STATE_GROUPS and name == SPAWN
            or name == "PlayerState" and (group or "").endswith("_PC_C")
            or name == "Owner" and row["object_net_guid"] is None
            or name in PROPERTIES and group == PROPERTIES[name][0])


def default(registry, item):
    label, outer = registry.get(item, (None, None))
    package, root = registry.get(outer, (None, None))
    if (not item & 1 or not outer or not outer & 1 or root is not None or not (package or "").startswith("/Game/")
            or package.endswith("/") or label != "Default__" + package.rsplit("/", 1)[1] + "_C"):
        raise WireError("request_default")
    return label


def decode(roster, run):
    row = run[0][1]
    actor, component, h = row["actor_net_guid"], row["object_net_guid"], row["handle"]
    if (roster.build not in SAMPLED_29 or row["group_path"] != CACHE or h not in ROUTES
            or roster.declared.get(CACHE, {}).get(h) != ROUTES[h] or actor not in roster.states
            or not roster.actors.on_channel(row) or not component or component & 1
            or roster.registry.get(component) != ("GunRequestComponent", actor)):
        raise WireError("request_identity")
    fn = ROUTES[h][0]
    slots = ARGS | {2: ("FulfillingPlayer", 570991431)} if fn == FULFILL else ARGS
    signature = roster.declared.get(GROUP + ":" + fn, {})
    fields = parameters(run, fn, slots, signature, {name for name, _ in slots.values()})
    for value in fields.values():
        check_typed_column(value, "value_i64", "request_projection")
    gun = row_reference(fields["RequestedGun"])
    if bool(gun) != (fn != CANCEL) or small(fields["RequestState"], 2) != int(bool(gun)):
        raise WireError("request_state")
    if gun and fields["RequestedGun"]["bit_count"] != 16:
        raise WireError("request_width")
    payer = None
    if fn == FULFILL:
        payer = row_reference(fields["FulfillingPlayer"])
        if payer not in roster.states or not roster.actors.at(payer, row):
            raise WireError("request_payer")
    return dict(function=fn, requested_gun_net_guid=gun, requested_gun=default(roster.registry, gun) if gun else None,
                payer_player_state_net_guid=payer)


def check_component(roster, actor, obj):
    label, outer = roster.registry.get(obj, (None, None))
    if (not obj or obj & 1 or obj in roster.actors.opens
            or label not in (None, "PurchasedItemComponent") or outer not in (None, actor)):
        raise WireError("purchase_component")


def property_value(roster, row):
    actor, obj, name = row["actor_net_guid"], row["object_net_guid"], row["field_name"]
    opened = roster.actors.on_channel(row)
    if not opened or not same_coordinates(row, row):
        raise WireError("purchase_actor")
    if name == "Owner":
        if row["group_path"] != opened["class_path"]:
            raise WireError("purchase_owner")
        return actor_ref(row, roster.declared)
    path, h, crc = PROPERTIES[name]
    if (not obj or (row["group_path"], row["handle"], row["compatible_checksum"]) != (path, h, crc)
            or roster.declared.get(path, {}).get(h) != (name, crc)):
        raise WireError("purchase_member")
    check_typed_column(row, "value_i64", "purchase_projection")
    if name == "Money":
        if obj & 1 or actor not in roster.states or roster.registry.get(obj) != ("MoneyManagementComponent", actor):
            raise WireError("purchase_money")
        return scalar(row, "i")
    check_component(roster, actor, obj)
    return row_reference(row)


class Write(NamedTuple):
    ordinal: int
    packet: int
    component: int | None
    value: int | None


class Evidence:
    def __init__(self):
        self.items, self.debits, self.money = defaultdict(lambda: defaultdict(list)), defaultdict(list), {}

    def observe(self, roster, i, row):
        name, actor, obj = row["field_name"], row["actor_net_guid"], row["object_net_guid"]
        ms, packet = row["time_ms"], row["packet_id"]
        try:
            value = property_value(roster, row)
        except WireError:
            value = None
        write = Write(i, packet, obj, value)
        if name != "Money":
            self.items[ms, actor][name].append(write)
            return
        before = self.money.get((actor, obj))
        if before and before[0] <= ms and before[1].packet <= packet:
            previous = before[1]
            if value is not None and previous.value is not None and value < previous.value:
                self.debits[ms, actor].append(dict(row_ordinal=i, prior_row_ordinal=previous.ordinal, amount=previous.value - value))
        self.money[actor, obj] = ms, write

    def purchases(self):
        found = defaultdict(list)
        for (ms, actor), group in self.items.items():
            if group.keys() != PURCHASE_NAMES or any(len(records) != 1 for records in group.values()):
                continue
            owner, asset, buyer = (group[name][0] for name in ("Owner", ASSET, BUYER))
            if (not owner.value or not asset.value or not buyer.value or buyer.component != asset.component
                    or asset.component in (owner.value, asset.value, buyer.value)):
                continue
            key = ms, asset.value, buyer.value, owner.value
            found[key].append(dict(actor_net_guid=actor, item_component_net_guid=asset.component,
                                   owner_row_ordinal=owner.ordinal, purchaseable_row_ordinal=asset.ordinal,
                                   buyer_row_ordinal=buyer.ordinal, first_packet_id=min(owner.packet, asset.packet, buyer.packet),
                                   first_row_ordinal=min(owner.ordinal, asset.ordinal, buyer.ordinal)))
        return found


class Ledger:
    def __init__(self, roster):
        self.roster = roster
        self.calls, self.pending = [], {}
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.evidence = Evidence()

    def read(self, records):
        for run in split_calls(records, HEADS):
            self.call(run)
        return self.results()

    def call(self, run):
        i, row = run[0]
        state, obj = key = row["actor_net_guid"], row["object_net_guid"]
        record = dict(first_row_ordinal=i, last_row_ordinal=run[-1][0], requester_player_state_net_guid=state,
                      request_component_net_guid=obj, time_ms=row["time_ms"], packet_id=row["packet_id"])
        self.calls.append(record)
        prior = self.pending.pop(key, ())
        try:
            record.update(decode(self.roster, run), status="decoded")
        except WireError as exc:
            self.counts["rejected_calls"] += 1
            record.update(status=str(exc))
            return
        if prior and any(prior[-1][k] > record[k] for k in ("time_ms", "packet_id")):
            prior = ()
        fn = record["function"]
        if fn == MAKE:
            self.counts["make"] += 1
            if prior:
                self.counts["make_replaced" if len(prior) == 1 else "superseded_request"] += 1
            self.pending[key] = (record,)
        elif fn == CANCEL:
            self.counts["cancel"] += 1
            if len(prior) == 1:
                record.update(make_row_ordinal=prior[0]["first_row_ordinal"])
                self.pending[key] = (*prior, record)
            else:
                self.counts["cancelled_without_make"] += 1
        else:
            self._fulfill(record, state, prior)

    def _fulfill(self, call, state, prior):
        paired = (len(prior) == 2 and prior[1]["time_ms"] == call["time_ms"]
                  and prior[0]["requested_gun_net_guid"] == call["requested_gun_net_guid"])
        payer = call["payer_player_state_net_guid"]
        a, b = (self.roster.teams.player_code(s, call) for s in (state, payer))
        same = a["code"] == b["code"] if a and b else None
        body = self.roster.current_body(state, call, call["first_row_ordinal"])
        call.update(make_row_ordinal=prior[0]["first_row_ordinal"] if paired else None,
                    cancel_row_ordinal=prior[1]["first_row_ordinal"] if paired else None,
                    requester_team=a, payer_team=b, same_team=same, body=body)
        self.counts["fulfill"] += 1
        self.counts["fulfilled_without_cancel"] += not paired
        self.counts["payer_equals_recipient"] += state == payer
        self.counts["unknown_team"] += same is None
        self.counts["foreign_team"] += same is False
        self.counts["no_body"] += body is None

    def results(self):
        counts, claims = self.counts.copy(), Counter()
        purchases = self.evidence.purchases()
        outcomes = []
        for row in self.calls:
            if row.get("function") != FULFILL:
                continue
            ms, payer = row["time_ms"], row["payer_player_state_net_guid"]
            row["same_time_debits"] = self.evidence.debits.get((ms, payer), [])
            counts["no_debit"] += not row["same_time_debits"]
            options = []
            if (row["same_team"] and row["body"] and row["cancel_row_ordinal"] is not None
                    and row["requester_player_state_net_guid"] != payer):
                key = ms, row["requested_gun_net_guid"], payer, row["body"]["character_net_guid"]
                options = [entry for entry in purchases.get(key, ()) if entry["first_packet_id"] >= row["packet_id"]
                           and entry["first_row_ordinal"] > row["last_row_ordinal"]]
            claims.update(entry["actor_net_guid"] for entry in options)
            outcomes.append((row, options))
        for row, options in outcomes:
            result = None
            status = "ambiguous_purchase" if options else "no_purchase"
            if len(options) == 1:
                option, = options
                status = "used_purchase"
                if claims[option["actor_net_guid"]] == 1:
                    status = "exact_purchase"
                    entry = self.roster.registry.get(option["item_component_net_guid"])
                    detail = "unregistered" if entry is None else "partial" if None in entry else "verified"
                    result = dict(option, component_registry=detail)
            row.update(purchase_status=status, purchase=result)
            counts[status] += 1
        counts["pending_at_end"] = len(self.pending)
        counts["live_at_end"] = sum(len(cycle) == 1 for cycle in self.pending.values())
        return dict(counts=dict(counts), calls=self.calls)


def build(source: Export, rows, registry, actors=None):
    if not any(row["group_path"] == CACHE for _, row in rows):
        return Ledger(None).results()
    if source.info.get("replay_build") not in SAMPLED_29 or not source.has("actors"):
        return None
    roster = Roster(source.build, main_declarations(source.info), registry, actors or Actors.read(source))
    ledger = Ledger(roster)
    calls = []
    for i, row in rows:
        name = row["field_name"]
        if row["group_path"] == CACHE:
            calls.append((i, row))
        elif name in PURCHASE_NAMES or name == "Money":
            ledger.evidence.observe(roster, i, row)
        else:
            roster.observe(i, row)
    return ledger.read(calls)
