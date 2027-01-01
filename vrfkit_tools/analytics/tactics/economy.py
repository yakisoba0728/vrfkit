"""Reconcile purchases, custody and carry-over before classifying kills."""

from __future__ import annotations

from collections import Counter

from .model import _MAX_MS, _action, _clock, _first, _id, _match, _token


def _item(e):
    ref = _id(_first(e.data, "item_instance", "item_id"))
    return (ref, _id(e.data.get("generation"))) if ref is not None else None


def _value(e):
    return _clock(_first(e.data, "price", "value", "replacement_price"))


def _buy(r):
    purchases, refunds, requests = {}, set(), set()
    for e in r.by["buyrequest"]:
        request = _id(e.data.get("request"))
        if e.t < r.start and _action(e) == "fulfill" and request is not None:
            requests.add((request, e.a, e.b))
    for e in r.by["purchase"]:
        item = _item(e)
        if e.t >= r.start or not item or not e.a:
            continue
        if e.data.get("refund") is True or _action(e) == "refund" or e.data.get("returned") is True:
            refunds.add(item)
        elif item in purchases and purchases[item] != e:
            purchases[item] = None
        else:
            purchases[item] = e
    inventory = sorted(r.by["equipment"] + r.by["loot"], key=lambda e: e.t)
    paid, gifts, fulfilled = Counter(), Counter(), set()
    for item, e in purchases.items():
        if not e or item in refunds:
            continue
        cost = _clock(e.data.get("net_paid"))
        if not cost:
            continue
        paid[e.a] += cost
        if e.a == e.b or not r.allies(e.a, e.b):
            continue
        history = [m for m in inventory if e.t <= m.t < r.start and _item(m) == item]
        delivered = e.data.get("delivered") is True
        if history:
            last = history[-1]
            delivered = last.a == e.b and _action(last) not in ("drop", "unequip", "ground")
        if delivered:
            gifts[e.a] += cost
            key = _id(e.data.get("request")), e.a, e.b
            if key in requests:
                fulfilled.add(key)
    return paid, gifts, fulfilled, len(refunds)


def _primary(e):
    return _token(e.data.get("slot")) == "primary" or e.data.get("rifle") is True


def _custody(r, following):
    inventory = sorted(
        [e for e in r.by["equipment"] + r.by["loot"] if _item(e) and _primary(e)], key=lambda e: e.t
    )
    ground, held, dropped, pending = {}, {}, {}, {}
    upgrades, saves = [], []

    def retained(pid, now):
        if pid in pending:
            pickup, increase = pending.pop(pid)
            now = min(now, r.cuts.get(pickup.segment, _MAX_MS), r.stops.get((pid, pickup.life), _MAX_MS))
            if now >= min(pickup.t + 1000, r.end if r.end is not None else _MAX_MS + 1):
                upgrades.append(
                    {"round": r.number, "actor": pid, "time_ms": pickup.t, "value_gain": increase}
                )

    for e in inventory:
        if not e.a:
            continue
        item = _item(e)
        old = held.get(e.a)
        if _action(e) in ("drop", "ground", "unequip"):
            if old and _item(old) == item:
                retained(e.a, e.t)
                dropped[e.a] = e.t, held.pop(e.a)
            if _action(e) != "unequip":
                ground[item] = e
            continue
        if old and _item(old) == item:
            continue
        if old and old.life != e.life:
            old = None
        retained(e.a, e.t)
        if not old and e.a in dropped and e.t - dropped[e.a][0] <= 1000:
            old = dropped.pop(e.a)[1]
        source = ground.pop(item, None)
        if (
            source
            and source.t <= e.t
            and source.a != e.a
            and source.segment == e.segment
            and r.live(e.t)
            and _action(e) == "pickup"
            and old
            and old.life == e.life
            and old.segment == e.segment
            and _item(old) != item
        ):
            before, after = _value(old), _value(e)
            if before is not None and after is not None and after > before:
                pending[e.a] = e, after - before
        held[e.a] = e
    if r.end is not None:
        for pid in list(pending):
            retained(pid, r.stops.get((pid, held[pid].life), r.end))
    winner = _id(r.meta.get("winning_team"))
    if (
        not following
        or r.end is None
        or winner not in r.teams.values()
        or r.cuts
        or following.meta.get("reset")
        or following.meta.get("side_switch")
        or r.attack is None
        or r.attack != following.attack
        or r.number is None
        or following.number != r.number + 1
    ):
        return upgrades, saves
    for pid, item in held.items():
        if r.teams.get(pid) in (None, winner) or item.t >= r.end or item.data.get("rifle") is not True:
            continue
        if (pid, item.life) in r.stops or _item(item)[1] is None:
            continue
        buy = [
            e
            for e in following.by["equipment"] + following.by["purchase"] + following.by["loot"]
            if e.a == pid and e.t < following.start and _primary(e)
        ]
        first = min(buy, key=lambda e: e.t, default=None)
        if (
            first
            and first.kind == "equipment"
            and _item(first) == _item(item)
            and _action(first) != "unequip"
            and first.data.get("carry_over") is True
        ):
            saves.append({"round": r.number, "actor": pid, "value": _value(item)})
    return upgrades, saves


def analyze_economy_impact(match_data) -> dict:
    """Count observed spending, proven deliveries, upgrades, carry and frag classes.

    Net paid credits use distinct Purchase.item_instance, beneficiary and
    delivered or equipment evidence before live start. Use generation and
    carry_over on the next buy for a rifle save. Both rounds must have
    consecutive declared numbers. A pre-kill objective lock
    requires no_alternative plus an all-defuser lower bound strictly greater
    than the remaining upper bound. Open kills carry no inferred win value.
    """
    rounds = _match(match_data).rounds
    frags, upgrades, saves = [], [], []
    paid, given, requests = Counter(), Counter(), Counter()
    excluded = 0
    for i, r in enumerate(rounds):
        spent, gifts, fulfilled, refunds = _buy(r)
        paid.update(spent)
        given.update(gifts)
        requests.update(payer for _, payer, _ in fulfilled)
        excluded += refunds
        improved, carried = _custody(r, rounds[i + 1] if i + 1 < len(rounds) else None)
        upgrades.extend(improved)
        saves.extend(carried)
        for k in r.by["all_kills"]:
            lo = _clock(k.data.get("min_defuse_ms"))
            hi = _clock(k.data.get("remaining_upper_ms"))
            decision = _clock(r.meta.get("decision_ms"))
            if decision is None:
                decision = r.end
            if decision is not None and k.t >= decision:
                kind = "post_round_exit"
            elif (
                lo is not None
                and hi is not None
                and lo > hi
                and k.data.get("no_alternative") is True
                and r.attack == r.teams[k.a]
                and any(p.t < k.t for p in r.by["plant"])
            ):
                kind = "objective_locked_exit"
            elif k.data.get("deciding") is True or k.data.get("interrupts_attempt") is True:
                kind = "impactful"
            else:
                kind = "open" if decision is not None else "unknown"
            frags.append({"round": r.number, "actor": k.a, "target": k.b, "time_ms": k.t, "category": kind})
    return {
        "kills": frags,
        "saved_rifles": saves,
        "upgrades": upgrades,
        "excluded_refunds": excluded,
        "payers": [
            {
                "actor": p,
                "paid": paid[p],
                "given": given[p],
                "fulfilled": requests[p],
                "generosity_pct": round(100 * given[p] / paid[p], 2),
            }
            for p in sorted(paid)
        ],
    }
