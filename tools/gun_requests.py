"""Compare ordered gun requests to separate purchase, owner and money writes."""
from __future__ import annotations

from collections import Counter, defaultdict

from atomic_io import is_file, load_manifest
from combat_actors import Roster, SPAWN
from continuous_effects import command_parameters, signature, split_calls
from continuous_values import scalar, small
from effect_links import actor_ref
from export_scan import SAMPLED_29
from inventory_slots import row_reference
from movement_evidence import Actors
from player_identity import PLAYER_STATE_GROUPS
from replication_schema import main_declarations
from team_state import TEAM
from wire_bits import WireError, check_typed_column, same_coordinates

GROUP = "/Script/ShooterGame.GunRequestComponent"
CACHE = GROUP + "_ClassNetCache"
PURCHASE = "/Script/ShooterGame.PurchasedItemComponent"
MONEY = "/Script/ShooterGame.MoneyManagementComponent"
CANCEL, FULFILL, MAKE = ("NetMulticast" + verb + "GunRequest" for verb in ("Cancel", "Fulfill", "Make"))
ROUTES = {0: (CANCEL, 4271824674), 1: (FULFILL, 1564672233), 2: (MAKE, 1542813171)}
ARGUMENTS = {0: ("RequestedGun", 2534735593), 1: ("RequestState", 2305320373)}
FULFILL_ARGS = ARGUMENTS | {2: ("FulfillingPlayer", 570991431)}
HEADS = {fn + ".RequestedGun" for fn, _ in ROUTES.values()}
PROJECTIONS = dict.fromkeys(("RequestedGun", "RequestState", "FulfillingPlayer"), "value_i64")
PROPERTIES = {"Money": (MONEY, 2, 2437143533), "Purchaseable": (PURCHASE, 2, 1335589074),
              "PurchasingPlayerState": (PURCHASE, 4, 1171100612)}
PURCHASE_NAMES = {"Owner", "Purchaseable", "PurchasingPlayerState"}
COUNTS = ("make", "cancel", "fulfill", "rejected_calls", "make_replaced", "cancelled_without_make",
          "fulfilled_without_cancel", "superseded_request", "pending_at_end", "live_at_end",
          "payer_equals_recipient", "foreign_team", "unknown_team", "no_body", "no_debit",
          "ambiguous_purchase", "used_purchase", "exact_purchase", "no_purchase")


def relevant(row):
    group, name = row["group_path"], row["field_name"]
    return (group in (CACHE, TEAM) or (group in PLAYER_STATE_GROUPS and name == SPAWN)
            or (name == "PlayerState" and (group or "").endswith("_PC_C"))
            or (name == "Owner" and row["object_net_guid"] is None)
            or (name in PROPERTIES and PROPERTIES[name][0] == group))


def _default(registry, gun):
    label, outer = registry.get(gun, (None, None))
    package, root = registry.get(outer, (None, None))
    if (not gun & 1 or not outer or not outer & 1 or root is not None
            or not package or not package.startswith("/Game/") or not package.rsplit("/", 1)[-1]
            or label != "Default__" + package.rsplit("/", 1)[-1] + "_C"):
        raise WireError("request_default")
    return label


def decode(roster, rows):
    """Check an entire RPC, including its one outer and contiguous argument order."""
    first = rows[0][1]
    state, obj, h = first["actor_net_guid"], first["object_net_guid"], first["handle"]
    route = ROUTES.get(h)
    if (roster.build not in SAMPLED_29 or not route or roster.declared.get(CACHE, {}).get(h) != route
            or first["group_path"] != CACHE or state not in roster.states or not roster.actors.on_channel(first)
            or not obj or obj & 1 or roster.registry.get(obj) != ("GunRequestComponent", state)):
        raise WireError("request_identity")
    fn = route[0]
    slots = FULFILL_ARGS if fn == FULFILL else ARGUMENTS
    sig = signature(fn, slots, roster.declared.get(GROUP + ":" + fn, {}))
    args = command_parameters(rows, sig, {k for k, _ in slots.values()}, PROJECTIONS, reason="request_projection")
    gun = row_reference(args["RequestedGun"])
    active = small(args["RequestState"], 2, "value_i64")
    if active != int(bool(gun)) or bool(gun) != (fn != CANCEL):
        raise WireError("request_state")
    if gun and args["RequestedGun"]["bit_count"] != 16:
        raise WireError("request_width")
    payer = row_reference(args["FulfillingPlayer"]) if fn == FULFILL else None
    if fn == FULFILL and (payer not in roster.states or not roster.actors.at(payer, first)):
        raise WireError("request_payer")
    return {"function": fn, "requested_gun_net_guid": gun, "requested_gun": _default(roster.registry, gun) if gun else None,
            "payer_player_state_net_guid": payer}


def _property(roster, row):
    name = row["field_name"]
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    opened = roster.actors.on_channel(row)
    if not opened or not same_coordinates(row, row):
        raise WireError("purchase_actor")
    if name == "Owner":
        if opened["class_path"] != row["group_path"]:
            raise WireError("purchase_owner")
        return actor_ref(row, roster.declared)
    group, h, crc = PROPERTIES[name]
    if (not obj or (row["group_path"], row["handle"], row["compatible_checksum"]) != (group, h, crc)
            or roster.declared.get(group, {}).get(h) != (name, crc)):
        raise WireError("purchase_member")
    check_typed_column(row, "value_i64", "purchase_projection")
    if name != "Money":
        label, outer = roster.registry.get(obj, (None, None))
        if (obj & 1 or obj in roster.actors.opens or label not in (None, "PurchasedItemComponent")
                or outer not in (None, actor)):
            raise WireError("purchase_component")
        return row_reference(row)
    if (actor not in roster.states or obj & 1
            or roster.registry.get(obj) != ("MoneyManagementComponent", actor)):
        raise WireError("purchase_money")
    return scalar(row, "<i", "value_i64")


class Evidence:
    def __init__(self):
        self.items = defaultdict(lambda: defaultdict(list))
        self.money = {}
        self.debits = defaultdict(list)

    def observe(self, roster, i, row):
        actor, obj, name = row["actor_net_guid"], row["object_net_guid"], row["field_name"]
        try:
            value = _property(roster, row)
        except WireError:
            value = None
        t, packet = row["time_ms"], row["packet_id"]
        if name != "Money":
            self.items[t, actor][name].append((i, packet, obj, value))
            return
        prior = self.money.get((actor, obj))
        if (prior and prior[0] <= t and prior[1] <= packet and prior[2] is not None
                and value is not None and value < prior[2]):
            self.debits[t, actor].append({"row_ordinal": i, "prior_row_ordinal": prior[3], "amount": prior[2] - value})
        self.money[actor, obj] = t, packet, value, i

    def purchases(self):
        """A component may lack a registry entry. Keep its two fields on the same actor and object."""
        index = defaultdict(list)
        for (t, actor), writes in self.items.items():
            if set(writes) != PURCHASE_NAMES or any(len(entries) != 1 for entries in writes.values()):
                continue
            owner, item, buyer = (writes[k][0] for k in ("Owner", "Purchaseable", "PurchasingPlayerState"))
            if (not owner[3] or not item[3] or not buyer[3] or item[2] != buyer[2]
                    or item[2] in (owner[3], item[3], buyer[3])):
                continue
            index[t, item[3], buyer[3], owner[3]].append({
                "actor_net_guid": actor, "item_component_net_guid": item[2],
                "owner_row_ordinal": owner[0], "purchaseable_row_ordinal": item[0],
                "buyer_row_ordinal": buyer[0], "first_row_ordinal": min(owner[0], item[0], buyer[0]),
                "first_packet_id": min(owner[1], item[1], buyer[1])})
        return index


class Ledger:
    def __init__(self, roster):
        self.roster = roster
        self.pending = {}
        self.calls = []
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.evidence = Evidence()

    def call(self, rows):
        i, first = rows[0]
        state, obj = key = first["actor_net_guid"], first["object_net_guid"]
        rec = {"first_row_ordinal": i, "last_row_ordinal": rows[-1][0], "time_ms": first["time_ms"],
               "packet_id": first["packet_id"], "requester_player_state_net_guid": state,
               "request_component_net_guid": obj}
        self.calls.append(rec)
        try:
            rec.update(decode(self.roster, rows))
        except WireError as error:
            rec["status"] = str(error)
            self.counts["rejected_calls"] += 1
            self.pending.pop(key, None)
            return
        rec["status"] = "decoded"
        latest = self.pending.pop(key, None)
        if latest and (latest[-1]["time_ms"] > rec["time_ms"] or latest[-1]["packet_id"] > rec["packet_id"]):
            latest = None
        if rec["function"] == MAKE:
            self.counts["make"] += 1
            if latest:
                self.counts["superseded_request" if len(latest) == 2 else "make_replaced"] += 1
            self.pending[key] = (rec,)
        elif rec["function"] == CANCEL:
            self.counts["cancel"] += 1
            if latest and len(latest) == 1:
                rec["make_row_ordinal"] = latest[0]["first_row_ordinal"]
                self.pending[key] = (latest[0], rec)
            else:
                self.counts["cancelled_without_make"] += 1
        else:
            self.fulfill(rec, state, latest)

    def fulfill(self, rec, state, latest):
        self.counts["fulfill"] += 1
        i = rec["first_row_ordinal"]
        payer = rec["payer_player_state_net_guid"]
        paired = bool(latest and len(latest) == 2 and latest[1]["time_ms"] == rec["time_ms"]
                      and latest[0]["requested_gun_net_guid"] == rec["requested_gun_net_guid"])
        rec["make_row_ordinal"] = latest[0]["first_row_ordinal"] if paired else None
        rec["cancel_row_ordinal"] = latest[1]["first_row_ordinal"] if paired else None
        self.counts["fulfilled_without_cancel"] += not paired
        self.counts["payer_equals_recipient"] += payer == state
        a = self.roster.teams.player_code(state, rec)
        b = self.roster.teams.player_code(payer, rec)
        same = a["code"] == b["code"] if a and b else None
        rec.update(requester_team=a, payer_team=b, same_team=same)
        self.counts["unknown_team"] += same is None
        self.counts["foreign_team"] += same is False
        rec["body"] = self.roster.current_body(state, rec, i)
        self.counts["no_body"] += rec["body"] is None

    def results(self):
        counts = self.counts.copy()
        purchases = self.evidence.purchases()
        claims = Counter()
        joins = []
        for rec in self.calls:
            if rec.get("function") != FULFILL:
                continue
            payer, t = rec["payer_player_state_net_guid"], rec["time_ms"]
            rec["same_time_debits"] = self.evidence.debits.get((t, payer), [])
            counts["no_debit"] += not rec["same_time_debits"]
            candidates = []
            if (rec["body"] and rec["same_team"] and payer != rec["requester_player_state_net_guid"]
                    and rec["cancel_row_ordinal"] is not None):
                key = t, rec["requested_gun_net_guid"], payer, rec["body"]["character_net_guid"]
                candidates = [p for p in purchases.get(key, ()) if p["first_row_ordinal"] > rec["last_row_ordinal"]
                              and p["first_packet_id"] >= rec["packet_id"]]
            claims.update(p["actor_net_guid"] for p in candidates)
            # Competing purchases still count as claims, but only a sole match can be reported.
            joins.append((rec, len(candidates), candidates[0] if len(candidates) == 1 else None))
        for rec, count, purchase in joins:
            status = "no_purchase"
            if count > 1:
                status = "ambiguous_purchase"
            elif purchase is not None:
                status = "used_purchase" if claims[purchase["actor_net_guid"]] > 1 else "exact_purchase"
            rec["purchase_status"] = status
            rec["purchase"] = purchase if status == "exact_purchase" else None
            if rec["purchase"]:
                obj = rec["purchase"]["item_component_net_guid"]
                entry = self.roster.registry.get(obj)
                rec["purchase"]["component_registry"] = (
                    "unregistered" if entry is None else "partial" if None in entry else "verified")
            counts[status] += 1
        counts["pending_at_end"] = len(self.pending)
        counts["live_at_end"] = sum(len(v) == 1 for v in self.pending.values())
        return {"counts": dict(counts), "calls": self.calls}


def build(export, rows, registry, actors):
    if not any(r["group_path"] == CACHE for _, r in rows):
        return Ledger(None).results()
    if not is_file(export / "manifest.json") or not is_file(export / "actors.parquet"):
        return None
    manifest = load_manifest(export)
    if manifest.get("replay_build") not in SAMPLED_29:
        return None
    roster = Roster(manifest["replay_build"], main_declarations(manifest), registry, actors or Actors.read(export))
    ledger = Ledger(roster)
    for i, row in rows:
        if row["group_path"] == CACHE:
            continue
        if row["field_name"] in PURCHASE_NAMES or row["field_name"] == "Money":
            ledger.evidence.observe(roster, i, row)
        else:
            roster.observe(i, row)
    for window in split_calls(((i, r) for i, r in rows if r["group_path"] == CACHE), HEADS):
        ledger.call(window)
    return ledger.results()
