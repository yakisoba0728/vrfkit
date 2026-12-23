#!/usr/bin/env python3
"""Derive economy.json from an export: per-player per-round money and loadout
value, and the purchase log.

`round_snapshots` come from `OwnerExclusivePlayerInfo.RoundInfos`, an array of
(RoundNumber, StartOfRoundMoney, StartOfRoundLoadoutValue, EndOfRoundMoney,
EndOfRoundLoadoutValue). The exporter writes each changed member as a child row
`RoundInfos[i].<member>` next to the raw window; when a window has no child rows
(an export made without them) it is decoded from its bits with the member
handles the export declares (manifest net_field_export_groups, or
checkpoint_export_fields.parquet). Where a window has both they must agree, or
the run fails.

The `Start*` members are 0 on every row of every measured export (13.01-13.11,
12.10: 0 of 1,000+ rows non-zero), so they are not reported: `start_money` is the
`MoneyManagementComponent.StartOfRoundMoney` write of the round and
`start_loadout_value` is null. A start member that ever turns non-zero is
reported as `round_infos_start_money` / `_loadout_value` instead of dropped.
A round whose component write was not sent (an unchanged value is never resent)
takes the last earlier write and is counted.

`purchases` are the equippable actors that carry a `PurchasedItemComponent`
(`Purchaseable` resolved through net_guids.parquet, `PurchasingPlayerState`
joined to the manifest). `purchased_for_other` compares the buyer with the
subject the actor's first `Owner` names. `PurchasableTransactionSource` is null
when it was not replicated (0 is the default, so it is never sent): 2 is a
teammate's purchase (17 of 17 on 13.01/13.11 had buyer != owner), 12 and 14 are
the buyer's own.

`end_money` is the money `RoundInfos` closes the round with: after the round's
rewards on 13.01/13.10/13.11 (equal to the round's last `Money` write on 170 of
170, 40 of 40 and 230 of 230 snapshots) but not on china-13.11 (0 of 50) or all
of 13.08 (109 of 160), so it is reported with `end_money_before_rewards` (the
scalar `EndOfRoundBeforeRewardsMoney`) and never summed or compared across
builds; the tally of `Money` agreement is in the counts.

Rounds are the `roundStarted` events; the buy phase follows the event, so a
purchase belongs to the round whose event precedes it.
"""

from __future__ import annotations

import bisect
import json
from collections import Counter, defaultdict
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import run_json_cli
from equippable_table import EQUIPPABLE_BY_PATH
from player_identity import PLAYER_STATE_GROUPS, load_player_bodies
from wire_bits import InputError, iter_selected, read_parquet, read_selected, text, parse_array

SCHEMA_VERSION = 1
OEPI_GROUP = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
MONEY_GROUP = "/Script/ShooterGame.MoneyManagementComponent"
PURCHASED_GROUP = "/Script/ShooterGame.PurchasedItemComponent"
ROUND_INFOS = "RoundInfos"
BEFORE_REWARDS = "EndOfRoundBeforeRewardsMoney"
ROUND_INFO_MEMBERS = ("RoundNumber", "StartOfRoundMoney", "StartOfRoundLoadoutValue",
                      "EndOfRoundMoney", "EndOfRoundLoadoutValue")
START_MEMBERS = {"StartOfRoundMoney": "round_infos_start_money",
                 "StartOfRoundLoadoutValue": "round_infos_start_loadout_value"}
MONEY_FIELDS = ("Money", "StartOfRoundMoney", "TotalMoneyGranted")
PURCHASE_FIELDS = ("Purchaseable", "PurchasingPlayerState", "PurchasableTransactionSource",
                   "bIsCurrentSessionPurchase")
#: Every RoundInfos member is an int32.
MEMBER_WIDTH = 32
_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path", "field_name",
            "handle", "bit_count", "raw_bits", "value_i64", "value_bool"]
_OWNER_GROUPS = (OEPI_GROUP, *PLAYER_STATE_GROUPS)

COUNT_KEYS = (
    "RoundInfos child rows", "RoundInfos child rows without a value", "RoundInfos raw windows",
    "RoundInfos windows from child rows",
    "RoundInfos windows decoded from bits", "RoundInfos windows with both (agreeing)",
    "RoundInfos windows with both (disagreeing)", "RoundInfos windows that did not decode",
    "RoundInfos start members non-zero", "RoundInfos elements without a RoundNumber",
    "RoundInfos actors without a player", "RoundInfos actors whose controller names two players",
    "roundStarted events without a round number",
    "before rewards rows without a time",
    "money component rows", "money component rows without a value", "money rows without a time",
    "money component actors without a player",
    "start money carried from an earlier round",
    "end money before rewards carried from an earlier round",
    "money rows before the first round", "end money equals the last Money write",
    "end money differs from the last Money write", "end money without a Money write",
    "end money with an untyped last Money write",
    "purchase actors", "purchases without a buyer", "purchases with an unknown buyer",
    "purchases without a resolvable item", "purchases for another player",
    "purchase source 2 with buyer == owner", "purchases before the first round",
    "purchases without a time", "purchase owners without a player",
)


def declared_members(export: Path, manifest: dict, group_suffix: str, names=None) -> dict:
    """{handle: member name} the export declares for the group whose path ends
    with `group_suffix`, from the manifest's export groups and, when the export
    has checkpoint tables, from checkpoint_export_fields.parquet. A handle
    named two ways fails the run. `names` limits the result to those names; a
    suffix of `_<number>_<32 hex>` (the game's property GUID suffix) is
    removed first."""
    import re

    suffix = re.compile(r"_\d+_[0-9A-F]{32}$")
    found: dict = {}

    def add(handle, name):
        name = suffix.sub("", name)
        if names is not None and name not in names:
            return
        if found.setdefault(handle, name) != name:
            raise ValueError(f"{group_suffix} handle {handle} is declared as {found[handle]} "
                             f"and {name}")

    for group in manifest.get("net_field_export_groups", ()):
        if group["path"].endswith(group_suffix):
            for field in group["fields"]:
                add(field["handle"], field["name"])
    groups_path, fields_path = (export / "checkpoint_export_groups.parquet",
                                export / "checkpoint_export_fields.parquet")
    if groups_path.exists() != fields_path.exists():
        raise ValueError(f"{group_suffix} checkpoint declaration tables are incomplete: "
                         "checkpoint_export_groups.parquet and "
                         "checkpoint_export_fields.parquet must exist together")
    if groups_path.exists() and fields_path.exists():
        groups = read_parquet(groups_path, columns=["checkpoint_index", "ordinal", "group_path"])
        wanted = {(c, o) for c, o, p in zip(groups.column("checkpoint_index").to_pylist(),
                                            groups.column("ordinal").to_pylist(),
                                            groups.column("group_path").to_pylist())
                  if p.endswith(group_suffix)}
        if wanted:
            table = read_parquet(fields_path, columns=["checkpoint_index", "group_ordinal",
                                                       "handle", "rendered_name"])
            for c, o, handle, name in zip(table.column("checkpoint_index").to_pylist(),
                                          table.column("group_ordinal").to_pylist(),
                                          table.column("handle").to_pylist(),
                                          table.column("rendered_name").to_pylist()):
                if (c, o) in wanted:
                    add(handle, name)
    return found


def decode_round_infos(raw: bytes, bit_count: int, members: dict) -> dict:
    """{(index, member): int} of one RoundInfos window; any bit not accounted
    for, an undeclared handle or a width other than 32 raises InputError."""
    _, _, leaves = parse_array(raw, bit_count, allowed=set(members))
    writes = {}
    for index, handle, width, payload in leaves:
        if width != MEMBER_WIDTH:
            raise InputError(f"RoundInfos member {members[handle]} is {width} bits wide")
        writes[(index, members[handle])] = int.from_bytes(payload, "little", signed=True)
    return writes


def _mask(batch):
    names = text(batch, "field_name")
    exact = pc.is_in(names, value_set=pa.array([ROUND_INFOS, "Owner", BEFORE_REWARDS, *MONEY_FIELDS,
                                                *PURCHASE_FIELDS]))
    return pc.or_(exact, pc.starts_with(names, ROUND_INFOS + "["))


def _rounds(export: Path, counts=None):
    """([start times], [round numbers]) from the roundStarted events, by time.

    A roundStarted row without a word0 keeps its time boundary with a None
    round number and is counted; dropping it would shift every later round.
    A row without an integer time cannot be ordered and fails the run."""
    table = read_parquet(export / "events.parquet", columns=["group", "time1", "word0"])
    rows = []
    for g, t, n in zip(pc.cast(table.column("group"), pa.string()).to_pylist(),
                       table.column("time1").to_pylist(),
                       table.column("word0").to_pylist()):
        if g != "roundStarted":
            continue
        if type(t) is not int:
            raise ValueError(f"roundStarted event has no usable time: {t!r}")
        if n is not None and type(n) is not int:
            raise ValueError(f"roundStarted event has no usable round number: {n!r}")
        if n is None and counts is not None:
            counts["roundStarted events without a round number"] += 1
        rows.append((t, n))
    rows.sort(key=lambda row: (row[0], row[1] is not None, row[1] if row[1] is not None else 0))
    return [t for t, _ in rows], [n for _, n in rows]


def _position(time_ms, packet_id):
    """Ordering key with a missing coordinate before any present one."""
    return (time_ms is not None, time_ms if time_ms is not None else 0,
            packet_id is not None, packet_id if packet_id is not None else 0)


def _latest(writes):
    """The last write by (time_ms, packet_id); an exact tie keeps physical order."""
    best = None
    for write in writes:
        if best is None or _position(write[0], write[1]) >= _position(best[0], best[1]):
            best = write
    return best


def _owners(rows: dict, groups: tuple) -> dict:
    return {actor: value for (group, actor), value in rows.items() if group in groups}


def build(export: Path) -> dict:
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    members = declared_members(export, manifest, "OwnerExclusivePlayerInfo",
                               names=set(ROUND_INFO_MEMBERS))
    subjects = {p["actor_net_guid"]: p["subject"] for p in manifest.get("players", ())
                if p.get("actor_net_guid") is not None}
    starts, round_numbers = _rounds(export, counts)

    owner, windows = {}, defaultdict(lambda: {"child": {}, "raw": []})
    order, money, purchase, first_owner = [], defaultdict(list), {}, {}
    before_rewards = defaultdict(list)
    for _, row in iter_selected(export / "fields.parquet", _COLUMNS, _mask):
        name, actor, group = row["field_name"], row["actor_net_guid"], row["group_path"]
        if name == "Owner":
            if group in _OWNER_GROUPS:
                owner[(group, actor)] = row["value_i64"]
            else:  # the first Owner an equippable names, kept for the purchases
                first_owner.setdefault(actor, row["value_i64"])
        elif name == BEFORE_REWARDS:
            if group == OEPI_GROUP:
                if type(row["time_ms"]) is not int:
                    counts["before rewards rows without a time"] += 1
                else:
                    before_rewards[actor].append(
                        (row["time_ms"], row["packet_id"], row["value_i64"]))
        elif name == ROUND_INFOS or name.startswith(ROUND_INFOS + "["):
            if group != OEPI_GROUP:
                continue
            key = (actor, row["packet_id"])
            if key not in windows:
                order.append(key)
            if name == ROUND_INFOS:
                counts["RoundInfos raw windows"] += 1
                windows[key]["raw"].append((row["raw_bits"], row["bit_count"]))
            else:
                counts["RoundInfos child rows"] += 1
                if row["value_i64"] is None:
                    counts["RoundInfos child rows without a value"] += 1
                index, _, member = name[len(ROUND_INFOS) + 1:].partition("].")
                windows[key]["child"][(int(index), member)] = row["value_i64"]
        elif group == MONEY_GROUP:
            counts["money component rows"] += 1
            if row["value_i64"] is None:
                counts["money component rows without a value"] += 1
            if type(row["time_ms"]) is not int:
                counts["money rows without a time"] += 1
                continue
            money[actor].append((row["time_ms"], row["packet_id"], name, row["value_i64"]))
        elif group == PURCHASED_GROUP:
            record = purchase.setdefault(actor, {})
            record.setdefault("time_ms", row["time_ms"])
            record[name] = row["value_bool"] if name == "bIsCurrentSessionPurchase" else row["value_i64"]

    state = defaultdict(dict)  # (actor, index) -> {member: value}
    for key in order:
        window = windows[key]
        decoded = None
        if window["raw"]:
            try:
                decoded = {}
                for raw, bit_count in window["raw"]:
                    decoded.update(decode_round_infos(raw, bit_count, members))
            except (InputError, KeyError):
                counts["RoundInfos windows that did not decode"] += 1
                decoded = None
        child = window["child"]
        if child and decoded is not None:
            agree = child == decoded
            counts["RoundInfos windows with both (agreeing)" if agree
                   else "RoundInfos windows with both (disagreeing)"] += 1
        if child:
            counts["RoundInfos windows from child rows"] += 1
            writes = child
        elif decoded is not None:
            counts["RoundInfos windows decoded from bits"] += 1
            writes = decoded
        else:
            continue
        for (index, member), value in writes.items():
            state[(key[0], index)][member] = value
    if counts["RoundInfos windows with both (disagreeing)"]:
        raise ValueError("RoundInfos child rows disagree with their raw windows in "
                         f"{counts['RoundInfos windows with both (disagreeing)']} window(s)")

    controllers = defaultdict(set)
    for actor, controller in _owners(owner, PLAYER_STATE_GROUPS).items():
        if actor in subjects and controller:
            controllers[controller].add(actor)
    oepi_player = {}
    for actor, controller in _owners(owner, (OEPI_GROUP,)).items():
        candidates = controllers.get(controller, set())
        if len(candidates) == 1:
            oepi_player[actor] = next(iter(candidates))
        elif len(candidates) > 1:
            counts["RoundInfos actors whose controller names two players"] += 1

    def window_of(t):
        index = bisect.bisect_right(starts, t) - 1
        return index if index >= 0 else None

    per_round = defaultdict(lambda: defaultdict(list))  # (state actor, round index) -> field -> [(t, packet, v)]
    for actor, rows in money.items():
        if actor not in subjects:
            counts["money component actors without a player"] += 1
            continue
        for t, packet, name, value in rows:
            index = window_of(t)
            if index is None:
                counts["money rows before the first round"] += 1
            else:
                per_round[(actor, index)][name].append((t, packet, value))

    snapshots = []
    seen_actors = set()
    for (actor, index), values in sorted(state.items()):
        player = oepi_player.get(actor)
        if player is None and actor not in seen_actors:
            counts["RoundInfos actors without a player"] += 1
        seen_actors.add(actor)
        number = values.get("RoundNumber")
        if number is None:
            counts["RoundInfos elements without a RoundNumber"] += 1
        row = {"subject": subjects.get(player), "player_state_net_guid": player,
               "owner_info_net_guid": actor, "round_index": index, "round_number": number,
               "start_money": None, "start_loadout_value": None,
               "end_money": values.get("EndOfRoundMoney"),
               "end_loadout_value": values.get("EndOfRoundLoadoutValue"),
               "end_money_before_rewards": None, "total_money_granted": None, "money_low": None,
               "round_infos_start_money": None, "round_infos_start_loadout_value": None}
        for member, column in START_MEMBERS.items():
            if values.get(member):
                counts["RoundInfos start members non-zero"] += 1
                row[column] = values[member]
        window = window_of_round(starts, round_numbers, number)
        if window is not None:
            hi = starts[window + 1] if window + 1 < len(starts) else None
            written = [(t, p, v) for t, p, v in before_rewards.get(actor, ())
                       if hi is None or t < hi]
            if written:  # an unchanged value is not resent: the last write stands
                latest = _latest(written)
                row["end_money_before_rewards"] = latest[2]
                counts["end money before rewards carried from an earlier round"] += (
                    latest[0] < starts[window])
        if player is not None and window is not None:
            fields = per_round.get((player, window), {})
            starts_now = fields.get("StartOfRoundMoney")
            if starts_now:
                row["start_money"] = _latest(starts_now)[2]
            else:  # an unchanged property is not sent again: its last value stands
                earlier = [(t, p, v) for w in range(window)
                           for t, p, v in per_round.get((player, w), {}).get("StartOfRoundMoney", ())]
                if earlier:
                    row["start_money"] = _latest(earlier)[2]
                    counts["start money carried from an earlier round"] += 1
            money_writes = fields.get("Money")
            if money_writes:
                values = [v for _, _, v in money_writes]
                row["money_low"] = None if any(v is None for v in values) else min(values)
                last = _latest(money_writes)[2]
                if row["end_money"] is not None:
                    if last is None:
                        counts["end money with an untyped last Money write"] += 1
                    else:
                        counts["end money equals the last Money write" if last == row["end_money"]
                               else "end money differs from the last Money write"] += 1
            elif row["end_money"] is not None:
                counts["end money without a Money write"] += 1
            granted = [(t, p, v) for w in range(window + 1)
                       for t, p, v in per_round.get((player, w), {}).get("TotalMoneyGranted", ())]
            row["total_money_granted"] = _latest(granted)[2] if granted else None
        snapshots.append(row)
    snapshots.sort(key=lambda r: (
        r["subject"] or "",
        r["round_number"] if r["round_number"] is not None else -1,
        r["owner_info_net_guid"] is not None,
        r["owner_info_net_guid"] if r["owner_info_net_guid"] is not None else 0,
        r["round_index"]))

    purchases = _purchases(export, manifest, subjects, purchase, first_owner, starts, round_numbers,
                           counts)
    summary = {"round_snapshots": len(snapshots), "purchases": len(purchases),
               "players": len({r["subject"] for r in snapshots if r["subject"]}),
               "purchases_by_transaction_source": dict(sorted(Counter(
                   "not replicated" if p["transaction_source"] is None else str(p["transaction_source"])
                   for p in purchases).items())),
               "start_members_reported": bool(counts["RoundInfos start members non-zero"])}
    return {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
            "round_snapshots": snapshots, "purchases": purchases, "summary": summary,
            "counts": {key: counts[key] for key in COUNT_KEYS}}


def window_of_round(starts, numbers, number):
    """Index into `starts` of the roundStarted event carrying `number`, or None."""
    if number is None:
        return None
    matches = [i for i, n in enumerate(numbers) if n == number]
    return matches[0] if len(matches) == 1 else None


def _purchases(export, manifest, subjects, purchase, first_owner, starts, round_numbers,
               counts) -> list:
    counts["purchase actors"] = len(purchase)
    bodies = load_player_bodies(export, manifest).subjects
    wanted = pa.array(sorted(purchase), pa.uint32())
    classes = {}
    actors = read_selected(export / "actors.parquet", ["actor_net_guid", "class_path"],
                           lambda b: pc.is_in(b.column("actor_net_guid"), value_set=wanted))
    for guid, path in zip(actors["actor_net_guid"], actors["class_path"]):
        classes.setdefault(guid, path)
    items = {item: None for item in {p.get("Purchaseable") for p in purchase.values()} if item}
    if items:
        named = read_selected(export / "net_guids.parquet", ["net_guid", "path"],
                              lambda b: pc.is_in(b.column("net_guid"), value_set=pa.array(sorted(items), pa.uint32())))
        items.update(zip(named["net_guid"], named["path"]))
    rows = []
    for actor, record in sorted(purchase.items(),
                                key=lambda kv: _position(kv[1].get("time_ms"), kv[0])):
        purchaseable = record.get("Purchaseable") or None
        buyer_guid = record.get("PurchasingPlayerState") or None
        buyer = subjects.get(buyer_guid)
        if buyer_guid is None:
            counts["purchases without a buyer"] += 1
        elif buyer is None:
            counts["purchases with an unknown buyer"] += 1
        owner = first_owner.get(actor)
        owner_subject = bodies.get(owner)
        if owner and owner_subject is None:
            counts["purchase owners without a player"] += 1
        other = None if buyer is None or owner_subject is None else buyer != owner_subject
        counts["purchases for another player"] += bool(other)
        source = record.get("PurchasableTransactionSource")
        counts["purchase source 2 with buyer == owner"] += bool(source == 2 and other is False)
        item = items.get(purchaseable)
        counts["purchases without a resolvable item"] += item is None
        time_ms = record.get("time_ms")
        number = None
        if type(time_ms) is not int:
            counts["purchases without a time"] += 1
        else:
            index = bisect.bisect_right(starts, time_ms) - 1
            if index < 0:
                counts["purchases before the first round"] += 1
            else:
                number = round_numbers[index]
        path = classes.get(actor)
        hit = EQUIPPABLE_BY_PATH.get(path)
        rows.append({
            "time_ms": time_ms, "round_number": number, "equippable_net_guid": actor,
            "equippable_class_path": path, "equippable_name": hit[0] if hit else None,
            "purchaseable_net_guid": purchaseable, "purchaseable": item,
            "buyer_subject": buyer, "buyer_player_state_net_guid": buyer_guid,
            "owner_subject": owner_subject, "purchased_for_other": other,
            "transaction_source": source,
            "is_current_session_purchase": record.get("bIsCurrentSessionPurchase")})
    return rows


def summarize(document: dict, out: Path):
    yield (f"{document['summary']['round_snapshots']} round snapshot(s) for "
           f"{document['summary']['players']} player(s), {document['summary']['purchases']} purchase(s)")
    for key, value in document["counts"].items():
        yield f"  {key}: {value}"
    yield f"  purchases by transaction source: {document['summary']['purchases_by_transaction_source']}"
    snapshots = document["round_snapshots"]
    yield "  non-null: " + ", ".join(
        f"{column} {sum(r[column] is not None for r in snapshots)}"
        for column in ("subject", "round_number", "start_money", "end_money", "end_loadout_value",
                       "end_money_before_rewards", "total_money_granted", "money_low"))
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)],
                        indent=None, sort_keys=False)


if __name__ == "__main__":
    raise SystemExit(main())
