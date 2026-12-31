"""Custody, gun requests, ultimate observations and core effect links."""

from __future__ import annotations

import math
from collections.abc import Iterator

from .checks import check, fields, token, unique
from .links import Family
from .models import EFFECTS


def requests(c: Family, data: object) -> list[dict]:
    rows: list[dict] = []
    outstanding = {}
    claimed: set[int] = set()
    for row in c.rows(data, "t p op", "gun by make cancel purchase registry"):
        stamp, player = row["t"], row["p"]
        op = token(row["op"], ("make", "cancel", "fulfill"))
        if op == "make":
            fields(row, "t p op", optional="gun")
            outstanding[player] = len(rows)
            rows.append(row)
            continue
        make = c.link(row, "make", rows)
        if make is not None:
            check(make["op"] == "make" and make["p"] == player and c.segment(make["t"]) == c.segment(stamp))
        if op == "cancel":
            fields(row, "t p op", optional="make")
            check(make is None or row["make"] == outstanding.get(player))
        else:
            purchase = token(row.get("purchase"), ("exact", "none", "ambiguous", "reused", "unresolved"))
            if "by" in row:
                row["by"] = c.person(row["by"])
            cancel = c.link(row, "cancel", rows, claimed)
            check((make is None) == (cancel is None))
            if make is not None and cancel is not None:
                check(cancel["op"] == "cancel" and cancel.get("make") == row["make"])
                check(cancel["p"] == player and cancel["t"] == stamp and player not in outstanding)
                check("gun" in row and row["gun"] == make.get("gun"))
            if "registry" in row:
                check(purchase == "exact")
                token(row["registry"], ("verified", "partial", "unregistered"))
            if purchase == "exact":
                check(make and "by" in row and row["by"] != player)
                check(c.core.players[player] and c.core.players[player] == c.core.players[row["by"]])
        outstanding.pop(player, None)
        rows.append(row)
    return rows


def pickups(c: Family, data: object) -> Iterator[dict]:
    claimed: set[int] = set()
    for row in c.rows(data, "t p gun", "at drop"):
        drop = c.link(row, "drop", c.review.get("weaponDrops"), claimed)
        if drop:
            check(drop["gun"] == row["gun"] and drop["t"] <= row["t"])
            check(c.segment(drop["t"]) == c.segment(row["t"]))
        yield row


def transfers(c: Family, data: object) -> Iterator[dict]:
    claimed_pickups: set[int] = set()
    claimed_requests: set[int] = set()
    drops = c.review.get("weaponDrops")
    available = c.review.get("weaponPickups") if drops is not None else None
    for row in c.rows(data, "t from to gun", "pickup request"):
        sender, receiver = c.person(row["from"]), c.person(row["to"])
        check(sender != receiver)
        pickup = c.link(row, "pickup", available, claimed_pickups)
        if pickup:
            check((pickup["t"], pickup["p"], pickup["gun"]) == (row["t"], receiver, row["gun"]))
            check(drops is not None and "drop" in pickup and drops[pickup["drop"]]["p"] == sender)
        request = c.link(row, "request", c.review.get("gunRequests"), claimed_requests)
        if request:
            check(request["op"] == "fulfill" and request["purchase"] == "exact")
            check((request["by"], request["p"], request["gun"]) == (sender, receiver, row["gun"]))
            check(request["t"] <= row["t"] and c.segment(request["t"]) == c.segment(row["t"]))
        yield row


def steps(c: Family, data: object) -> Iterator[dict]:
    # Scan sorted state writes once. Opposing values at the same tick give no witness.
    history: dict[int, tuple[int | None, int | None]] = {}
    tick = -1
    position = 0
    states = c.core.states
    writes: dict[int, int | None] = {}
    seen: set[int] = set()
    for row in c.rows(data, "t p", "held acquired interrupted"):
        player = row["p"]
        if row["t"] != tick:
            tick = row["t"]
            writes.clear()
            seen.clear()
            while position < len(states) and states[position]["t"] <= tick:
                state = states[position]
                position += 1
                if state["t"] == tick and "ult" in state:
                    key, value = state["p"], state["ult"]
                    if writes.setdefault(key, value) != value:
                        writes[key] = None
        unique(seen, player)
        if "interrupted" in row:
            check(row["interrupted"] is True and len(row) == 3)
            history.pop(player, None)
        else:
            check("held" in row or "acquired" in row)
            old_held, old_total = history.get(player, (None, None))
            if "held" in row:
                check(c.integer(row["held"], 9) == writes.get(player))
            if "acquired" in row:
                check(c.integer(row["acquired"]) > 0)
            held, total = row.get("held", old_held), row.get("acquired", old_total)
            if total is not None:
                check(held is None or held <= total)
                if old_total is not None:
                    check(
                        total >= old_total
                        and (old_held is None or held is not None and held - old_held <= total - old_total)
                    )
            history[player] = held, total
        yield row


def uses(c: Family, data: object) -> list[dict]:
    uses: list[dict] = []
    for row in c.rows(data, "t", "p repeatOf"):
        first = c.link(row, "repeatOf", uses)
        if first:
            check("repeatOf" not in first and first.get("p") == row.get("p") and first["t"] == row["t"])
        uses.append(row)
    return uses


def effects(c: Family, data: object, *, lineage: bool) -> Iterator[dict]:
    ends: dict[int, float] = {}
    claimed: set[int] = set()
    signals = {"cloud": "smoke", "burrowed": "trap", "screen": "wall"}
    extra = "owner instigator hops" if lineage else "p end signal"
    for row in c.rows(data, "t event", extra):
        event = fields(c.link(row, "event", c.core.events, claimed if lineage else None))
        t, stop = row["t"], event.get("end", math.inf)
        check(event["kind"] in EFFECTS and event["t"] <= t < stop and c.segment(event["t"]) == c.segment(t))
        if lineage:
            check("owner" in row or "instigator" in row)
            check(("instigator" in row) == ("hops" in row))
            for name in ("owner", "instigator"):
                if name in row:
                    row[name] = c.person(row[name])
            if "hops" in row:
                check(c.integer(row["hops"], 2) > 0)
        else:
            key = row["event"]
            ends[key] = c.interval(row, ends.get(key, -1))
            if "signal" in row:
                signal = token(row["signal"], signals)
                check(event["kind"] == signals[signal] and row.get("end", t) <= stop)
        yield row
