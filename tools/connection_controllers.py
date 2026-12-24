"""Compare PlayerState.Owner refs with the controller's own view at the same time."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from wire_bits import WireError

KINDS = ("initial", "after_clear", "after_nonzero", "clear")
METRICS = (
    "writes", "repeated", "missing", "conflict", "conflict_includes_4", "new_conflict",
    "rotated_conflict", "consensus_afk", "consensus_1", "consensus_2", "consensus_3", "consensus_4",
    "rotated_consensus_1", "prior_view", "view", "previous_view", "same_time_view", "same_time_4",
    "same_update_4", "rotated_view", "next_4_1000", "both_before", "both_after",
)


def _pairs(votes):
    return {(v["afk"], v["status"]) for v in votes}


def _matching(votes, controller):
    return [v for v in votes if v["controller_net_guid"] == controller]


def _kind(current, previous):
    if not current:
        return "clear"
    if previous is None:
        return "initial"
    return "after_nonzero" if previous else "after_clear"


def _compare(counts, record, prior, other):
    votes = record["votes"]
    controller = record["controller_net_guid"]
    previous = record["previous_controller_net_guid"]
    time = record["time_ms"]
    pairs, rotated = _pairs(votes), _pairs(other)
    counts["writes"] += 1
    counts["repeated"] += previous == controller
    counts["missing"] += not pairs
    counts["conflict"] += len(pairs) > 1
    counts["new_conflict"] += len(pairs) > 1 and pairs != _pairs(prior)
    counts["conflict_includes_4"] += len(pairs) > 1 and any(s == 4 for _, s in pairs)
    counts["rotated_conflict"] += len(rotated) > 1
    if len(pairs) == 1:
        afk, status = next(iter(pairs))
        counts["consensus_afk"] += afk
        counts["consensus_" + str(status)] += 1
    counts["rotated_consensus_1"] += len(rotated) == 1 and next(iter(rotated))[1] == 1
    counts["rotated_view"] += bool(_matching(other, controller))
    counts["prior_view"] += bool(_matching(prior, controller))
    counts["previous_view"] += bool(_matching(votes, previous))
    later = record["next_consensus"]
    if later is not None and later["time_ms"] - time <= 1000 and later["status"] == 4:
        counts["next_4_1000"] += 1
    matches = _matching(votes, controller)
    if len(matches) != 1:
        return
    (own,) = matches
    counts["view"] += 1
    ordinal = record["physical_row_ordinal"]
    counts["both_before"] += max(own["owner_row_ordinal"], own["array_row_ordinal"]) < ordinal
    counts["both_after"] += min(own["owner_row_ordinal"], own["array_row_ordinal"]) > ordinal
    if own["owner_time_ms"] == own["array_time_ms"] == time:
        counts["same_time_view"] += 1
        if own["status"] == 4:
            counts["same_time_4"] += 1
            counts["same_update_4"] += own["status_row_ordinal"] == own["array_row_ordinal"]


class Assignments:
    """Analyze every validated PlayerState.Owner write including repeated nulls."""

    def __init__(self, players):
        order = tuple(players)
        self.players = set(order)
        self.rotated = dict(zip(order, order[1:] + order[:1])) if len(order) > 1 else {}
        self.counts = {k: Counter(dict.fromkeys(METRICS, 0)) for k in KINDS}
        self.consensus = defaultdict(list)

    def observe(self, change):
        if change["kind"] == "consensus":
            self.consensus[change["player_state_net_guid"]].append(
                {key: change[key] for key in ("time_ms", "afk", "status")})

    def records(self, history):
        last = {}
        for write in history.player_owners:
            player = write["player_state_net_guid"]
            time = write["time_ms"]
            previous = last.get(player)
            if player not in self.players or (previous and previous["time_ms"] > time):
                raise WireError("controller_history")
            prior = previous["controller_net_guid"] if previous else None
            reference = write["controller_net_guid"]
            kind = _kind(reference, prior)
            current = history.timeline.at(time)
            votes = list(current.get(player, ()))
            history.member_origins(votes)
            values = self.consensus[player]
            i = bisect_right(values, time, key=itemgetter("time_ms"))
            record = {
                **write, "kind": kind, "previous_controller_net_guid": prior,
                "previous_row_ordinal": previous["physical_row_ordinal"] if previous else None,
                "votes": votes, "next_consensus": dict(values[i]) if i < len(values) else None,
            }
            before = history.timeline.at(time - 1).get(player, ())
            _compare(self.counts[kind], record, before, current.get(self.rotated.get(player), ()))
            last[player] = write
            yield record
