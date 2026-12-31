"""Materialize reward lifetimes and classify every observed round-end balance."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from ..parquet import Export, reward_arrays
from ..parquet.player_identity import manifest_subjects
from ._model import Table

LAYOUT = ("player_state_net_guid:l subject:s info_net_guid:l slot:i first_ms:l last_ms:l end:s "
          "reward_name:s instances:l grant_strategy:i source:i credits:l rewards:L")
LIMIT = 9000
EARLY = "Money written earlier at the timestamp of E"
CARRIED = "balance already the expected value, no Money row"
DISCONNECTED = "player not connected or AFK"
UNKNOWN = "info not joined to a PlayerState"
EQUAL = "equal"
AFTER = "equal, a round-start grant added after E"
INCLUDED = "equal, the round-start grant already in E"
EARLIER = "equal, a round-start grant in earlier Money"
RESET = "equal, reset to the GameStart/OvertimeStart credits"
EXTRA = "equal, overtime reset plus missing-player grant"
SPLIT = "equal, save grant in E and missing-player grant after E"
CAP = "of the equal, capped at 9000"
CHECKED = (EQUAL, AFTER, INCLUDED, EARLIER, RESET, EXTRA, SPLIT, CARRIED, DISCONNECTED, "unexplained")
UNCHECKED = (UNKNOWN, "no Money at or after E", "an element without Rewards", "no TrackedRewards window yet",
             "unobserved reward slots", "E without a value", "next Money without a value", "earlier Money without a value")
PREFIX = "round ends: "
COUNTS = (*reward_arrays.COUNTS, "element lives", "lives ended by truncation", "lives ended by rename",
          "lives open at the end", "info actors", "info actors joined to a PlayerState",
          "players without a manifest subject", EARLY, "round ends", *(PREFIX + s for s in (*CHECKED, *UNCHECKED, CAP)))


def _disconnected(history, point):
    latest = defaultdict(dict)
    for stamp, slot, changes in history:
        if stamp > point:
            break
        if changes:
            latest[slot].update(changes)
        else:
            latest.pop(slot, None)
    return any(v.get("bIsAfk") or v.get("ConnectionStatus") == 1 for v in latest.values())


def _balance(point, before, slots, money, counts):
    pending = sum(r.credits for r in slots if r.grant_strategy == 1)
    immediate = [r for r in slots if not r.grant_strategy and r.first_ms == point[0] and r.credits]
    resets = [r.credits for r in immediate if r.reward_name in ("GameStart", "OvertimeStart")]
    grant = sum(r.credits for r in immediate) - sum(resets)
    expected = min(before + pending, LIMIT)
    total = min(expected + grant, LIMIT)

    # An earlier write at the same millisecond is eligible only if there is
    # no later one in the same millisecond.
    i = bisect_left(money, point)
    early = (i > 0 and money[i - 1][0] == point[0] and (i == len(money) or money[i][0] > point[0]))
    counts[EARLY] += early
    if early:
        i -= 1
    if len(resets) > 1:
        return None, False
    prior = money[i - 1][-1] if i else None
    carried = prior in (resets or (expected, total))
    if i == len(money):
        return (CARRIED if carried else "no Money at or after E"), False
    stamp, _, _, actual = money[i]
    if actual is None:
        return ("earlier Money without a value" if early else "next Money without a value"), False
    names = {r.reward_name for r in immediate}
    if resets:
        if actual == resets[0]:
            return RESET, False
        if (len(immediate) == 2 and names == {"OvertimeStart", "MissingPlayer(s)"}
                and stamp == point[0] and all(r.first_packet == point[1] for r in immediate)
                and before == resets[0] and not pending and grant > 0 and actual == before + grant <= LIMIT):
            return EXTRA, False
    elif actual == expected:
        return (INCLUDED if grant else EQUAL), actual == LIMIT
    elif grant and actual == total:
        return (EARLIER if early else AFTER), actual == LIMIT
    elif (not early and prior is not None and len(immediate) == 2 and "MissingPlayer(s)" in names
          and names & {"LoseSaveRoundAttacker", "LoseSaveRoundDefender"}):
        missing = next(r.credits for r in immediate if r.reward_name == "MissingPlayer(s)")
        saved = grant - missing
        if saved > 0 and missing > 0 and prior + saved == before and actual == min(expected + missing, LIMIT):
            return SPLIT, actual == LIMIT
    return (CARRIED if carried and stamp > point[0] else None), False


def _reason(point, before, state, snapshots, money, connection, counts):
    if before is None:
        return "E without a value"
    if state is None:
        return UNKNOWN
    index = bisect_right(snapshots, point, key=itemgetter(0))
    if not index:
        return "no TrackedRewards window yet"
    _, slots, missing = snapshots[index - 1]
    if missing or any(s.grant_strategy is None or s.reward_name is None for s in slots):
        return "unobserved reward slots"
    if any(s.credits is None for s in slots):
        return "an element without Rewards"
    case, capped = _balance(point, before, slots, money, counts)
    counts[PREFIX + CAP] += capped
    return case or (DISCONNECTED if _disconnected(connection, point) else "unexplained")


def _coverage(counts, problems):
    n = sum(counts[PREFIX + category] for category in CHECKED)
    failed = counts[PREFIX + "unexplained"]
    if failed * 100 > n:
        problems.append(f"{failed} of {n} checked round ends are unexplained, over 1%")
    unknown = counts[PREFIX + UNKNOWN]
    if not n and unknown:
        problems.append(f"none of {counts['round ends']} round ends could be checked: {unknown} join no PlayerState")


def build(source: Export) -> Table:
    counts, problems = Counter(dict.fromkeys(COUNTS, 0)), []
    declared = reward_arrays.declarations(source.info, problems)
    if problems:
        return Table(LAYOUT, [], counts, tuple(problems))
    subjects = manifest_subjects(source.info)
    evidence = reward_arrays.Evidence(source, declared, counts, problems)
    viewers = evidence.connections()
    counts["info actors"] = len(evidence.windows)
    records = []
    for actor, windows in evidence.windows.items():
        state = evidence.players.get(actor)
        subject = subjects.get(state)
        counts["info actors joined to a PlayerState"] += state is not None
        counts["players without a manifest subject"] += state is not None and subject is None
        stream = evidence.replay(windows)
        if stream is None:
            return Table(LAYOUT, [], counts, tuple(problems))
        closed, snapshots = stream
        for r, end in closed:
            counts["element lives"] += 1
            counts["lives open at the end" if end == "open" else "lives " + end] += 1
            records.append(dict(player_state_net_guid=state, subject=subject, info_net_guid=actor, slot=r.slot,
                                first_ms=r.first_ms, last_ms=r.last_ms, end=end, reward_name=r.reward_name,
                                instances=r.instances, grant_strategy=r.grant_strategy, source=r.source,
                                credits=r.credits, rewards=list(r.rewards)))
        money = sorted(evidence.money[state])
        for point, before in evidence.ends[actor]:
            counts["round ends"] += 1
            category = _reason(point, before, state, snapshots, money, viewers[subject], counts)
            counts[PREFIX + category] += 1
    evidence.verify_children()
    _coverage(counts, problems)
    return Table(LAYOUT, records, counts, tuple(problems))
