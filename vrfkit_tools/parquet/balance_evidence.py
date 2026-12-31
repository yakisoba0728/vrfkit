"""Round balances, team loadout values and independent money-decrease witnesses."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
from itertools import groupby

from . import player_info
from .observations import LOADOUT, PURCHASE, ROUND_MONEY
from .packet_changes import CLOCK, changes, collapsed, switch_window, value_at
from .player_identity import PLAYER_STATE_GROUPS


def balances(streams, bindings):
    info = {k: collapsed(v, streams.ambiguous, "owner_info") for k, v in streams.owners.items()}
    people = {k: collapsed(v, streams.ambiguous, "player_owner") for k, v in streams.controllers.items()}
    rows = []
    for (guid, slot, kind), history in streams.balances.items():
        for t, packet, money in collapsed(history, streams.ambiguous, "round_balance"):
            if money is None:
                continue
            clock = t, packet
            owner = value_at(info.get(guid, ()), clock)
            states = [k for k, v in people.items() if owner and value_at(v, clock) == owner]
            unique = len(states) == 1 and sum(value_at(v, clock) == owner for v in info.values()) == 1
            direct = bindings.prior(*streams.balance_rows[guid, slot, t, packet])
            link = player_info.reconcile(states[0] if unique else None, [direct], witnesses=states)
            source = "unavailable"
            if link.player and link.direct:
                source = "PlayerState.PlayerInfo@prior"
            elif link.player:
                swift = streams.state_paths[link.player] == PLAYER_STATE_GROUPS[1]
                label = "Swiftplay_EoRCredits_PlayerState" if swift else "BombPlayerState"
                source = f"OwnerExclusivePlayerInfo.Owner@time -> {label}.Owner@time"
            rows.append(dict(time_ms=t, packet_id=packet, owner_exclusive_info_guid=guid, owner_controller_guid=owner,
                             player_state_guid=link.player, player_join_source=source, player_link=link.source,
                             controller_player_state_guid=link.controller, controller_player_state_candidates=link.controller_candidates,
                             direct_player_state_guid=link.direct, player_info_row_ordinals=link.ordinals,
                             round_info_slot=slot, value_kind=kind, money=money))
    if any(r["money"] and r["value_kind"] == ROUND_MONEY[0] for r in rows):
        return rows, 0
    retained = [r for r in rows if r["value_kind"] != ROUND_MONEY[0]]
    return retained, len(rows) - len(retained)


def loadouts(streams):
    groups = defaultdict(dict)
    for (*key, label), writes in sorted(streams.teams.items()):
        unique = len(set(writes)) == 1
        streams.ambiguous["team_loadout"] += not unique
        groups[tuple(key)][label] = writes[0] if unique else None
    for (team, source, slot, time, _), row in groups.items():
        total, mean = map(row.get, LOADOUT)
        matches = mean * 5 == total if total is not None and mean is not None else None
        yield dict(time_ms=time, team_state_guid=team, team_slot=slot, loadout_value=total,
                   average_loadout_value=mean, average_times_five_matches_total=matches, source=source)


def decreases(streams, owners, windows):
    debits, resets = [], []
    for guid, history in streams.money.items():
        for a, b, delta in changes(history, streams.ambiguous, "money"):
            if delta > 0:
                continue
            record = dict(time_ms=b[0], money_component_guid=guid, player_state_guid=owners.get(guid),
                          before=a[2], after=b[2], amount=-delta, evidence="MoneyManagementComponent.Money decrease")
            barrier = switch_window(windows, b[0])
            if barrier is None:
                debits.append(record)
            else:
                resets.append(dict(record, team_switch_ms=barrier[0], next_round_start_ms=barrier[1],
                                   evidence="MoneyManagementComponent.Money decrease between switchTeams and the next "
                                            "roundStarted (end of stream if none); no buy phase is open"))
    return debits, resets


def _purchases(writes, ambiguous):
    current, previous = {}, None
    for clock, records in groupby(sorted(writes), key=CLOCK):
        updates = defaultdict(set)
        for _, _, _, name, value in records:
            updates[name].add(value)
        for name, values in updates.items():
            if len(values) == 1:
                current[name] = values.pop()
            else:
                ambiguous["purchased_item"] += 1
                current.pop(name, None)
        pair = tuple(map(current.get, PURCHASE[:2]))
        if all(pair) and previous != pair:
            yield clock, pair, current.get(PURCHASE[2])
        previous = pair if all(pair) else None


def _nearby(index, time):
    low = bisect_left(index, (time - 2000,))
    high = bisect_left(index, (time + 2001,), lo=low)
    if low == high:
        return 0, None
    after = bisect_left(index, (time,), lo=low, hi=high)
    candidates = []
    if after > low:
        candidates.append(index[bisect_left(index, (index[after - 1][0],), lo=low, hi=after)])
    if after < high:
        candidates.append(index[after])
    return high - low, min(candidates, key=lambda r: (abs(time - r[0]), r[1]))[2]


def transactions(streams, debits, starts):
    by_player = defaultdict(list)
    for i, row in enumerate(debits):
        if row["player_state_guid"] is not None:
            by_player[row["player_state_guid"]].append((row["time_ms"], i, row))
    for index in by_player.values():
        index.sort()
    for (actor, obj), writes in streams.purchases.items():
        for (time, packet), (buyer, item), source in _purchases(writes, streams.ambiguous):
            count, nearest = _nearby(by_player[buyer], time)
            r = bisect_right(starts, time)
            yield dict(time_ms=time, source_packet_id=packet, round_ordinal=r - 1 if r else None,
                       purchased_item_component_actor_guid=actor, purchased_item_component_object_guid=obj,
                       purchasing_player_state_guid=buyer, purchaseable_guid=item, transaction_source=source,
                       nearby_money_decrease_count_2s=count, nearest_money_decrease_ms=nearest and nearest["time_ms"],
                       nearest_money_decrease_amount=nearest and nearest["amount"],
                       evidence="PurchasedItemComponent state transition; not a purchase ledger")
