"""Round snapshots and purchase components with separately witnessed identities."""
from __future__ import annotations

from collections import Counter

from ..parquet import Export, economy_balances, economy_fields
from ..parquet.ability_classes import ABILITY_CLASSES
from ..parquet.economy_fields import INFO, MEMBERS, START, Evidence
from ..parquet.equippable_table import ARMOR_BY_PATH, EQUIPPABLE_BY_PATH
from ..parquet.player_identity import manifest_subjects
from ..parquet.reader import selected_names
from ..parquet.replication_schema import resolved_members
from ..wire import InputError

COUNTS = (*economy_fields.COUNTS, *economy_balances.COUNTS,
          "RoundInfos start members non-zero", "RoundInfos elements without a RoundNumber",
          "purchase actors", "purchases without a buyer", "purchases with an unknown buyer",
          "purchase owners without a player", "purchases for another player", "purchase source 2 with buyer == owner",
          "purchases without a resolvable item", "purchases without a time", "purchases before the first round",
          "buyer and item identified", "unattributed ability components")


def _snapshots(evidence, subjects, members, rounds, counts):
    balances = economy_balances.Balances(rounds, evidence, subjects, counts)
    records = []
    supplied = set()
    for actor, index, values, link in evidence.snapshots(members, subjects, counts):
        player = link.player if link.player in subjects else None
        number = values.get("RoundNumber")
        counts["RoundInfos elements without a RoundNumber"] += number is None
        row = dict(owner_info_net_guid=actor, round_index=index, round_number=number,
                   player_state_net_guid=player, subject=subjects.get(player), player_join_source=link.source,
                   direct_player_state_net_guid=link.direct, controller_player_state_net_guid=link.controller,
                   player_info_row_ordinals=link.ordinals, controller_player_state_candidates=link.controller_candidates,
                   round_infos_values={k: values.get(k) for k in MEMBERS}, end_money=values.get("EndOfRoundMoney"),
                   end_loadout_value=values.get("EndOfRoundLoadoutValue"), start_money=None, start_loadout_value=None,
                   end_money_before_rewards=None, total_money_granted=None, money_low=None)
        balances.fill(row, actor, player, number)
        for member, column in START.items():
            row[column] = values.get(member)
            if row[column]:
                supplied.add(column)
                counts["RoundInfos start members non-zero"] += 1
        records.append(row)
    for column in set(START.values()) - supplied:
        for row in records:
            row[column] = None
    # Evidence is already ordered by actor and element within each player and round.
    return sorted(records, key=lambda r: (r["subject"] or "", -1 if r["round_number"] is None else r["round_number"]))


def _purchases(source, evidence, subjects, rounds, counts):
    purchases = evidence.purchases
    counts["purchase actors"] = len(purchases)
    keys = {p["Purchaseable"] for p in purchases.values() if p.get("Purchaseable")}
    classes, ambiguous = selected_names(source, purchases, actors=True)
    items, conflicting = selected_names(source, keys) if keys else ({}, set())
    if ambiguous or conflicting:
        raise InputError("conflicting purchase class or path")

    def order(actor):
        time = purchases[actor]["time_ms"]
        return -1 if time is None else time, actor

    for actor in sorted(purchases, key=order):
        record = purchases[actor]
        buyer_id = record.get("PurchasingPlayerState") or None
        item_id = record.get("Purchaseable") or None
        path, item = classes.get(actor), items.get(item_id)
        owner_guid = evidence.owners.first.get(actor)
        buyer, owner = subjects.get(buyer_id), evidence.bodies.get(owner_guid)
        other = None if buyer is None or owner is None else buyer != owner
        transaction = record.get("PurchasableTransactionSource")
        counts["purchases without a buyer"] += buyer_id is None
        counts["purchases with an unknown buyer"] += buyer_id is not None and buyer is None
        counts["purchase owners without a player"] += bool(owner_guid) and owner is None
        counts["purchases for another player"] += other is True
        counts["purchase source 2 with buyer == owner"] += transaction == 2 and other is False
        counts["purchases without a resolvable item"] += item is None
        number, stamp = None, record["time_ms"]
        if stamp is None:
            counts["purchases without a time"] += 1
        elif (idx := rounds.index(stamp)) < 0:
            counts["purchases before the first round"] += 1
        else:
            number = rounds.numbers[idx]
        ability, gear = ABILITY_CLASSES.get(path), EQUIPPABLE_BY_PATH.get(path)
        category = gear[1] if gear else None
        if path in ARMOR_BY_PATH:
            category = "armor"
        elif ability and ability.actor_category == "ability":
            category = "ability"
        kind = "incomplete"
        if buyer and item:
            kind = "buyer_and_item"
            counts["buyer and item identified"] += 1
        elif category == "ability" and buyer_id is None and item is None and item_id and item_id % 2 == 0:
            kind = "unattributed_ability"
            counts["unattributed ability components"] += 1
        yield dict(time_ms=stamp, round_number=number, evidence=kind, equippable_class_path=path,
                   equippable_net_guid=actor, equippable_name=gear[0] if gear else ARMOR_BY_PATH.get(path),
                   equippable_category=category, ability_name=ability and ability.ability_name,
                   ability_slot=ability and ability.ability_slot, purchaseable_net_guid=item_id, purchaseable=item,
                   buyer_subject=buyer, buyer_player_state_net_guid=buyer_id, owner_subject=owner,
                   purchased_for_other=other, transaction_source=transaction,
                   is_current_session_purchase=record.get("bIsCurrentSessionPurchase"))


def build(source: Export) -> dict:
    counts = Counter(dict.fromkeys(COUNTS, 0))
    subjects = manifest_subjects(source.info)
    fallback = []
    members, _ = resolved_members(source.root, source.info, INFO, names=MEMBERS, fallback=fallback)
    rounds = economy_balances.Rounds(source, counts)
    info = Evidence(source, counts)
    snapshots = _snapshots(info, subjects, members, rounds, counts)
    purchases = list(_purchases(source, info, subjects, rounds, counts))
    groups = Counter(row["evidence"] for row in purchases)
    transactions = Counter(str(row["transaction_source"]) if row["transaction_source"] is not None else "not replicated"
                           for row in purchases)
    summary = dict(checkpoint_only_member_handles=fallback, round_snapshots=len(snapshots), purchases=len(purchases),
                   players=len({row["subject"] for row in snapshots if row["subject"]}),
                   components_by_evidence=dict(sorted(groups.items())),
                   purchases_by_transaction_source=dict(sorted(transactions.items())),
                   start_members_reported=bool(counts["RoundInfos start members non-zero"]))
    return dict(schema_version=1, build=source.info.get("replay_build"), summary=summary,
                round_snapshots=snapshots, purchases=purchases, counts=dict(counts))
