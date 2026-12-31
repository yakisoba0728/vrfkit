"""Two-way cast matches with independent timing, target and team comparisons."""
from __future__ import annotations

from collections import Counter, defaultdict

from ..wire import WireError
from .death_events import LAG

TABLE = "/Game/Characters/Global/StringTables/Characters_Global_Strings.Characters_Global_Strings"
STATS = {"EnemiesBlinded": 0, "AlliesBlinded": 17}
WINDOW = 2000


def _amounts(change):
    if change["statistic"] != STATS[change["localized_stat"]] or change["string_table"] != TABLE:
        raise WireError("blind_statistic")
    recipients = change["targets"]
    states = {recipient["player_state_net_guid"] for recipient in recipients}
    if (not states or change["ambiguous"] or len(recipients) != len(states) or change["value"] != len(states)
            or any(not guid or guid & 1 for guid in states)):
        raise WireError("blind_count")
    for recipient in recipients:
        if recipient["ambiguous"]:
            raise WireError("blind_target")
        current, last = recipient["value"], recipient["previous_value"]
        if current == last:
            continue
        delta = current if last is None else current - last
        if delta < 0 or not change["first_row_ordinal"] <= recipient["value_row_ordinal"] < change["parent_row_ordinal"]:
            raise WireError("blind_amount")
        yield dict(recipient, amount=delta)


class Statistics:
    def __init__(self, records):
        self.changes, self.writes = [], []
        self.candidates = defaultdict(list)
        for change in records:
            if change["localized_stat"] not in STATS:
                continue
            i = len(self.changes)
            try:
                writes = list(_amounts(change))
                status = "decoded"
            except WireError as exc:
                writes, status = (), str(exc)
            self.changes.append(dict(change, change_index=i, status=status))
            for row in writes:
                j = len(self.writes)
                self.writes.append(dict(row, change_index=i, write_index=j))
                actor, state = change["source_character_net_guid"], change["source_player_state_net_guid"]
                if actor and state and row["amount"] > 0:
                    key = actor, state, change["round"], change["slot"], row["player_state_net_guid"]
                    self.candidates[key].append(j)

    def change(self, index):
        return self.changes[self.writes[index]["change_index"]]


def _key(entry):
    source, people, phase = entry["source"], entry["participants"], entry["phase"]
    if (entry["checkpoint_index"] is not None or entry["invalidated_at"] is not None or not source
            or not phase or phase["round"] is None or not people or not people["caster"] or not people["target"]):
        return None
    target, body, item = people["target"], source["body"], source["inventory"]
    if (target["controlled_pawn"] or target["body"]["character_net_guid"] != entry["actor_net_guid"]
            or people["caster"]["body"] != body or body["character_net_guid"] != source["instigator_net_guid"]
            or source["causer_net_guid"] != entry["values"]["CausingActor"] or source["item_net_guid"] != item["item_net_guid"]):
        return None
    return (body["character_net_guid"], body["player_state_net_guid"], phase["round"], item["slot"],
            target["body"]["player_state_net_guid"])


def _unique(options):
    counts = Counter(j for seq in options.values() for j in seq)
    return {i: seq[0] for i, seq in options.items() if len(seq) == 1 and counts[seq[0]] == 1}


def _lag(entry, change, shift=0):
    ms = entry["time_ms"] + shift
    return change["time_ms"] - ms, entry["phase"]["time_ms"] + change["time"] * 1000 - ms


def _candidates(entries, stats, shift):
    nearby, phase, causes = defaultdict(list), defaultdict(list), {}
    for i, entry in enumerate(entries):
        if key := _key(entry):
            causes[i] = entry["source"]["causer_net_guid"]
            for j in stats.candidates.get(key, ()):
                arrival, offset = _lag(entry, stats.change(j), shift)
                if -LAG <= arrival <= WINDOW:
                    nearby[i].append(j)
                    if abs(offset) <= LAG:
                        phase[i].append(j)
    # A later trap hit can retain an earlier cast time. Allow one direct
    # anchor, without treating an inferred pair as a new anchor.
    unique, casts, anchors = _unique(phase), defaultdict(set), defaultdict(list)
    for i, j in unique.items():
        casts[causes[i]].add(stats.change(j)["cast_index"])
        anchors[causes[i]].append(entries[i]["entry_index"])
    result = {i: (j, "phase", []) for i, j in unique.items() if len(casts[causes[i]]) == 1}
    used = {row[0] for row in result.values()}
    repeat = {i: [j for j in nearby[i] if j not in used and stats.change(j)["cast_index"] in casts[a]]
              for i, a in causes.items() if i not in result and len(casts[a]) == 1}
    for i, j in _unique(repeat).items():
        result[i] = j, "same_causer", anchors[causes[i]]
    return result, nearby, phase


def associate(entries, stats, valid):
    if not valid:
        for _ in entries:
            yield dict(basis="rejected_input", write_index=None)
        return
    pairs, nearby, timed = _candidates(entries, stats, 0)
    early, late = (_candidates(entries, stats, shift)[0] for shift in (-WINDOW, WINDOW))
    for i, entry in enumerate(entries):
        j, reason, anchors = pairs.get(i, (None, None, []))
        result = dict(write_index=j, basis=reason, anchor_entries=anchors, nearby_writes=nearby[i], phase_writes=timed[i],
                      earlier_control=early.get(i, (None,))[0], later_control=late.get(i, (None,))[0])
        if j is not None:
            change = stats.change(j)
            arrival, offset = _lag(entry, change)
            team = entry["participants"]["relation"]
            enemy = change["localized_stat"] == "EnemiesBlinded"
            result.update(cast_index=change["cast_index"], arrival_ms=arrival, phase_difference_ms=offset,
                          team_agrees=(team == "enemy") == enemy if team else None,
                          amount_difference=stats.writes[j]["amount"] - entry["values"]["InitialDuration"])
        yield result
