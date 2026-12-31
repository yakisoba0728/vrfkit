"""Synthetic RoundInfos, independent Money writes, purchases and sparse rewards."""
from __future__ import annotations

from .abilities import identity, synthetic_token
from .evidence import Window, actor, delta, export, field, packed, ref
from .match import PAWN, STATE, declarations, observed, snapshot
from .observations import INFO, MONEY, PURCHASE, label, member, net

ROUND = {n: (name, 1000 + n) for n, name in enumerate(("RoundNumber", "StartOfRoundMoney",
         "StartOfRoundLoadoutValue", "EndOfRoundMoney", "EndOfRoundLoadoutValue"), 10)}
PLAYER = {29: ("PlayerInfo", 2773443645)}
BEFORE = "EndOfRoundBeforeRewardsMoney"
ABILITY = "/Game/Characters/AggroBot/S0/Ability_Q/Ability_Q_Aggrobot_SeekerNade.Ability_Q_Aggrobot_SeekerNade_C"
REWARDS = {n: (name, 2000 + n) for n, name in enumerate(("Owner", BEFORE, "TrackedRewards", "RewardName",
           "InstancesOfReward", "RewardGrantStrategy", "Source", "LocalizedRewardName",
           *("Rewards" for _ in range(9)), "AllPlayersObfuscatedPlayerInformation",
           "SubjectUniqueId", "ConnectionStatus", "bIsAfk"))}
ROSTER = [dict(actor_net_guid=6, subject=synthetic_token(), character_net_guid=8),
          dict(actor_net_guid=10, subject="other", character_net_guid=12)]


def link(*, direct=6, controller=4):
    return [field("Owner", 20, 6, 4, group=STATE, bits=ref(4)),
            field("Owner", 21, 14, controller, group=INFO, bits=ref(controller)),
            member(STATE, PLAYER, 29, direct, 24, 14, ref(14))]


def balance(time, amount, key="Money", owner=6, component=16):
    return field(key, time, owner, amount, group=MONEY, object_net_guid=component,
                 bits=packed("i", amount) if amount is not None else None)


def round_info(i, time, amount, *, child=True, raw=True, number=None, start=0):
    changes = [(10, i if number is None else number), (11, start), (12, 0), (13, amount), (14, 100)]
    rows = []
    if child:
        for h, value in changes:
            rows.append(field(f"RoundInfos[{i}]." + ROUND[h][0], time, 14, value, group=INFO,
                              bits=packed("i", value), handle=h))
    if raw:
        payload = delta((i, [(h, packed("i", v)) for h, v in changes]))
        rows.append(field("RoundInfos", time, 14, group=INFO, handle=9, bits=payload))
    return rows


def payments():
    return [field("Owner", 90, 18, 12, bits=ref(12)),
            field("PurchasingPlayerState", 101, 18, 6, group=PURCHASE, object_net_guid=20, bits=ref(6)),
            field("Purchaseable", 101, 18, 31, group=PURCHASE, object_net_guid=20, bits=ref(31)),
            field("bIsCurrentSessionPurchase", 101, 18, True, group=PURCHASE, object_net_guid=20, bits=(b"\1", 1)),
            field("Purchaseable", 140, 22, 24, group=PURCHASE, object_net_guid=26, bits=ref(24))]


def economy(root, *, rows=None, overtime=False, saved=False, direct=6, controller=4, extra=(), events=None):
    sequence = [*link(direct=direct, controller=controller), balance(45, 800), *payments(),
                balance(105, 900, "StartOfRoundMoney"), balance(135, 540),
                field(BEFORE, 200, 14, 540, group=INFO), *round_info(0, 201, 5000, start=900),
                balance(250, 0, "StartOfRoundMoney"), balance(250, 5000, "TotalMoneyGranted"),
                balance(250, 5000), balance(300, 5000, "StartOfRoundMoney"), balance(350, 3100),
                *round_info(1, 400, 3100, child=False), *round_info(2, 550, 3100, raw=False)]
    if events is None:
        events = [observed("roundStarted", t, i) for i, t in enumerate((100, 300, 500))]
        if not overtime:
            events.insert(1, observed("switchTeams", 220, 0))
    groups = {STATE: PLAYER}
    if not saved:
        groups[INFO] = ROUND
    assets = [actor(6, STATE), actor(8, PAWN), actor(10, STATE), actor(12, PAWN), actor(14, INFO),
              actor(18, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"), actor(22, ABILITY)]
    fields = sorted([*(sequence if rows is None else rows), *extra], key=lambda r: r["time_ms"])
    return export(root, manifest=dict(declarations(groups), players=ROSTER), actors=assets,
                  fields=fields, events=events, net_guids=[net(31, "Catalog")], **snapshot({INFO: ROUND}, [], []))


def reward(name="WinRound", credits=3000, strategy=1, instances=1, source=2, all_slots=False):
    leaves = []
    for h, value, fmt in ((3, name, label), (4, instances, lambda x: packed("i", x)),
                          (5, strategy, lambda x: Window().put(x, 2).done()),
                          (6, source, lambda x: Window().put(x, 3).done())):
        if value is not None:
            leaves.append((h, fmt(value)))
    for i in range(9):
        if i == 1 and credits is not None:
            leaves.append((8 + i, packed("i", credits)))
        elif all_slots:
            leaves.append((8 + i, packed("i", i - 2)))
    return leaves


def reward_window(time, *updates, children=True, trailer=False, player=False):
    h = 17 if player else 2
    rows = []
    for index, changes in updates:
        for slot, payload in changes:
            if not children or slot not in (*range(8, 17), 19, 20):
                continue
            value = None if slot < 19 else payload[0][0] if slot == 19 else bool(payload[0][0])
            key = f"{REWARDS[h][0]}[{index}].{REWARDS[slot][0]}"
            rows.append(field(key, time, 14, value, group=INFO, handle=slot, bits=payload))
    data, n = delta(*updates)
    if trailer:
        data, n = data + b"\0", n + 8
    rows.append(member(INFO, REWARDS, h, 14, time, None, (data, n)))
    return rows


def viewer(time, status=1, *, afk=False):
    token = identity()
    return reward_window(time, (0, [(18, (token["raw_bits"], token["bit_count"])),
                                     (19, (bytes([status]), 3)), (20, (bytes([afk]), 1))]), player=True)


def rewards(root, *, rows=None, owners=True, declared=REWARDS, extra=()):
    values = [*reward_window(100, (0, reward(all_slots=True)), trailer=True),
              member(INFO, REWARDS, 1, 14, 120, 6600, packed("i", 6600)), balance(120, 9000),
              *reward_window(200, (0, [(3, label("LoseRound")), (9, packed("i", 1800))])),
              *reward_window(300)]
    selected = [*link()[:2]] if owners else []
    selected.extend(values if rows is None else rows)
    selected.extend(extra)
    return export(root, manifest=dict(declarations({INFO: declared}), players=ROSTER), fields=selected)
