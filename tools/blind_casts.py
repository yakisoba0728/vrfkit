"""Compare active blinds with the separately replicated cast statistics.

The count is over target states. A trap may hit someone a second time
without incrementing the count or replacing the effect's original time.
Timing, team and duration are separate comparisons. Only timing and the
actor links select candidates.
"""
from __future__ import annotations

from collections import defaultdict

from extract_kill_ledger import MAX_REPLICATION_LAG_MS as LAG
from wire_bits import WireError

TABLE = "/Game/Characters/Global/StringTables/Characters_Global_Strings.Characters_Global_Strings"
COUNTERS = {"EnemiesBlinded": 0, "AlliesBlinded": 17}
WINDOW = 2000


def _writes(change):
    name = change["localized_stat"]
    if change["statistic"] != COUNTERS[name] or change["string_table"] != TABLE:
        raise WireError("blind_statistic")
    targets = change["targets"]
    states = {t["player_state_net_guid"] for t in targets}
    if (change["ambiguous"] or not targets or len(states) != len(targets) or change["value"] != len(states)
            or any(not s or s & 1 for s in states)):
        raise WireError("blind_count")
    for target in targets:
        if target["ambiguous"]:
            raise WireError("blind_target")
        previous, value = target["previous_value"], target["value"]
        if value == previous:
            continue
        amount = value if previous is None else value - previous
        if amount < 0 or not change["first_row_ordinal"] <= target["value_row_ordinal"] < change["parent_row_ordinal"]:
            raise WireError("blind_amount")
        yield dict(target, amount=amount)


class Statistics:
    """Index only direct target writes. Keep rejected and unchanged counters visible."""

    def __init__(self, changes):
        self.changes, self.writes = [], []
        self.index = defaultdict(list)
        for change in changes:
            if change["localized_stat"] not in COUNTERS:
                continue
            n = len(self.changes)
            try:
                rows = list(_writes(change))
            except WireError as exc:
                self.changes.append(dict(change, change_index=n, status=str(exc)))
                continue
            self.changes.append(dict(change, change_index=n, status="decoded"))
            for row in rows:
                j = len(self.writes)
                self.writes.append(dict(row, change_index=n, write_index=j))
                who = change["source_character_net_guid"], change["source_player_state_net_guid"]
                # Some other abilities report literal zero target values
                # under the same label. Keep these distinct from a duration.
                if all(who) and row["amount"] > 0:
                    self.index[*who, change["round"], change["slot"], row["player_state_net_guid"]].append(j)

    def change(self, j):
        return self.changes[self.writes[j]["change_index"]]


def _key(e):
    phase, source, participants = e["phase"], e["source"], e["participants"]
    if (e["checkpoint_index"] is not None or e["invalidated_at"] is not None or not phase or phase["round"] is None
            or not source or not participants or not participants["caster"]):
        return None
    target, caster = participants["target"], source["body"]
    if (not target or target["controlled_pawn"] or target["body"]["character_net_guid"] != e["actor_net_guid"]
            or participants["caster"]["body"] != caster or source["instigator_net_guid"] != caster["character_net_guid"]
            or source["causer_net_guid"] != e["values"]["CausingActor"]
            or source["item_net_guid"] != source["inventory"]["item_net_guid"]):
        return None
    return (caster["character_net_guid"], caster["player_state_net_guid"], phase["round"], source["inventory"]["slot"],
            target["body"]["player_state_net_guid"])


def _unique(indices, options):
    """Only accept a sole candidate in both directions."""
    reverse = defaultdict(list)
    for i in indices:
        for j in options[i]:
            reverse[j].append(i)
    return {i: j for i in indices for j in options[i] if len(options[i]) == len(reverse[j]) == 1}


def _differences(e, change, shift):
    t = e["time_ms"] + shift
    return change["time_ms"] - t, e["phase"]["time_ms"] + change["time"] * 1000 - t


def _compare(entries, stats, shift):
    # A cast report can precede the manager in the same packet group or
    # arrive with a later batch. Compare the effect time at the hit phase,
    # even for a cast that began before the phase changed.
    nearby, timed = defaultdict(list), defaultdict(list)
    sources = {}
    for i, e in enumerate(entries):
        key = _key(e)
        if key is None:
            continue
        sources[i] = e["source"]["causer_net_guid"]
        for j in stats.index.get(key, ()):
            lag, gap = _differences(e, stats.change(j), shift)
            if -LAG <= lag <= WINDOW:
                nearby[i].append(j)
                if abs(gap) <= LAG:
                    timed[i].append(j)

    unique = _unique(sources, timed)
    casts, anchors = defaultdict(set), defaultdict(list)
    for i, j in unique.items():
        casts[sources[i]].add(stats.change(j)["cast_index"])
        anchors[sources[i]].append(i)

    # Repeated activations of the same deployed object can leave the
    # original statistic time untouched. Require another entry to bind
    # this exact causer to just one cast, without chaining inferences.
    direct = {i: j for i, j in unique.items() if len(casts[sources[i]]) == 1}
    used, extra = set(direct.values()), {}
    for i, actor in sources.items():
        if i not in direct and len(casts[actor]) == 1:
            extra[i] = [j for j in nearby[i] if j not in used and stats.change(j)["cast_index"] in casts[actor]]
    result = {i: (j, "phase", []) for i, j in direct.items()}
    for i, j in _unique(extra, extra).items():
        result[i] = j, "same_causer", [entries[k]["entry_index"] for k in anchors[sources[i]]]
    return result, nearby, timed


def associate(entries, stats, *, valid=True):
    """Return one comparison per entry, including the two displaced-clock controls."""
    if not valid:
        return [{"basis": "rejected_input", "write_index": None} for _ in entries]
    pairs, nearby, timed = _compare(entries, stats, 0)
    early, late = (_compare(entries, stats, shift)[0] for shift in (-WINDOW, WINDOW))
    results = []
    for i, e in enumerate(entries):
        j, basis, anchors = pairs.get(i, (None, None, []))
        value = dict(basis=basis, write_index=j, anchor_entries=anchors, nearby_writes=nearby[i],
                     phase_writes=timed[i], earlier_control=early[i][0] if i in early else None,
                     later_control=late[i][0] if i in late else None)
        if j is not None:
            change = stats.change(j)
            relation = e["participants"]["relation"]
            enemy = change["localized_stat"] == "EnemiesBlinded"
            lag, gap = _differences(e, change, 0)
            value.update(cast_index=change["cast_index"], arrival_ms=lag, phase_difference_ms=gap,
                         team_agrees=None if not relation else (relation == "enemy") == enemy,
                         amount_difference=stats.writes[j]["amount"]-e["values"]["InitialDuration"])
        results.append(value)
    return results
