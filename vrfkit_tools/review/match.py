"""Timeline transitions, votes, awards and spike-clock evidence."""

from __future__ import annotations

from collections import Counter, defaultdict
from collections.abc import Iterator

from ..core.privacy import TEAMS
from .checks import check, fields, token
from .links import Family


def transitions(c: Family, data: object) -> Iterator[dict]:
    occurrences: dict[tuple[int, str], int] = {}
    for row in c.rows(data, "t r phase", local=False):
        phase = token(row["phase"], ("buy", "reset", "live", "post", "switch", "result"))
        number = c.integer(row["r"], len(c.core.rounds))
        check(number > 0)
        row["r"] = number
        source = c.core.rounds[number - 1]
        t = row["t"]
        prior = occurrences.get((number, phase))
        if prior is not None:
            # Overtime allows two switches, one on each side of live play.
            check(number > 1 and phase == "switch" and "live" in source and "post" in source)
            check(prior <= source["live"] < source["post"] <= t)
        occurrences[number, phase] = t
        if phase == "result":
            check(
                t >= source["start"] and any(source.get(k) for k in ("winner", "result", "hasPlayedResult"))
            )
        else:
            check(c.segment(t) == number - 1)
            if phase in ("live", "post"):
                check(source.get(phase) == t)
            if phase == "buy":
                check(t <= source.get("live", source["end"]))
        yield row


def votes(c: Family, data: object) -> Iterator[dict]:
    for row in c.rows(data, "t kind states", "team stage yes no needed thresholdMet", local=False):
        token(row["kind"], ("timeout", "draw", "surrender"))
        if "team" in row:
            token(row["team"], TEAMS)
        if "stage" in row:
            check(row["kind"] == "draw" and c.integer(row["stage"], 3) > 0)
        states = []
        prior = 0
        for state in c.rows(row["states"], "t code", local=False):
            code = c.integer(state["code"], 4)
            check(code > prior)
            prior = code
            states.append(state)
        check(states and states[0]["t"] == row["t"])
        row["states"] = states
        for name in ("yes", "no", "needed"):
            if name in row:
                c.integer(row[name], 10)
        check(row.get("yes", 0) + row.get("no", 0) <= 10)
        if "thresholdMet" in row:
            check("yes" in row and row.get("needed") and row["thresholdMet"] is (row["yes"] >= row["needed"]))
        yield row


def _decision(vote: dict, expected: str) -> int:
    check(vote["kind"] == expected and vote.get("thresholdMet") is True)
    return next((s["t"] for s in vote["states"] if s["code"] == 3), -1)


def timeouts(c: Family, data: object) -> Iterator[dict]:
    claimed: set[int] = set()
    end = -1
    for row in c.rows(data, "t end", "vote", local=False):
        check(end <= row["t"] < c.integer(row["end"]))
        end = row["end"]
        vote = c.link(row, "vote", c.review.get("votes"), claimed)
        if vote is not None:
            check(_decision(vote, "timeout") == row["t"])
        yield row


def pauses(c: Family, data: object) -> Iterator[dict]:
    for row in c.rows(data, "t paused", local=False):
        check(type(row["paused"]) is bool)
        yield row


def completion(c: Family, data: object) -> dict:
    c.reserve(records=1)
    row = fields(data, "t awards basis played", optional="vote winner").copy()
    row["t"] = t = c.integer(row["t"])
    basis = token(row["basis"], ("playedLeader", "surrenderAwards", "tiedWithoutWinner"))
    winner = token(row["winner"], TEAMS) if "winner" in row else None
    fields(row["played"], "Red Blue", optional="")
    played = row["played"] = {team: c.integer(row["played"][team]) for team in TEAMS}
    tally: Counter[str] = Counter()
    unknown = award_count = 0
    for r in c.core.rounds:
        if r.get("scoreAward"):
            check(r.get("winner", winner) == winner)
            award_count += 1
        elif r.get("result") != "surrendered" and r.get("hasPlayedResult") is not False:
            if "winner" not in r:
                unknown += 1
            else:
                check(r["start"] <= t)
                tally[r["winner"]] += 1
    total = sum(played.values())
    check(all(played[key] >= tally[key] for key in TEAMS) and total <= sum(tally.values()) + unknown)
    awards: list[dict] = []
    for item in c.rows(row["awards"], "t index team", local=False):
        check(item["t"] == t and item["team"] == winner and c.integer(item["index"]) == total + len(awards))
        awards.append(item)
    row["awards"] = awards
    check(len(awards) >= award_count and bool(awards) == (basis == "surrenderAwards"))
    if basis == "tiedWithoutWinner":
        check(winner is None and played["Blue"] == played["Red"])
    else:
        check(winner and played[winner] + len(awards) > total - played[winner])
    vote = c.link(row, "vote", c.review.get("votes"))
    if vote is not None:
        expected = "surrender" if awards else "draw"
        check(basis != "playedLeader" and 0 <= _decision(vote, expected) <= t)
    return row


def clocks(c: Family, data: object) -> Iterator[dict]:
    plants: Counter[int | None] = Counter()
    ended = defaultdict(list)
    for event in c.core.events:
        kind = event["kind"]
        if kind in ("plant", "defuse", "explode"):
            segment = c.segment(event["t"], required=False)
            if kind == "plant":
                plants[segment] += 1
            else:
                ended[segment].append((event["t"], kind))
    claimed: set[int] = set()
    for row in c.rows(data, "t event samples increases unreadable", "terminal terminalAt"):
        stamp = row["t"]
        segment = c.segment(stamp)
        plant = fields(c.link(row, "event", c.core.events, claimed))
        check(
            plant["kind"] == "plant"
            and not plant.get("estimate")
            and plant["t"] == stamp
            and plants[segment] == 1
        )
        samples = c.integer(row["samples"])
        readable = samples - c.integer(row["unreadable"], samples)
        c.integer(row["increases"], max(0, readable - 1))
        check(("terminal" in row) == ("terminalAt" in row))
        if "terminal" in row:
            at = c.integer(row["terminalAt"])
            check(at >= stamp and c.segment(at) == segment)
            outcome = token(row["terminal"], ("defused", "exploded"))
            expected = "defuse" if outcome == "defused" else "explode"
            check(not ended[segment] or ended[segment] == [(at, expected)])
        yield row
