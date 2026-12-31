"""Round-time balances with explicit carry, missing writes, and reset handling."""
from __future__ import annotations

from bisect import bisect_right
from collections import defaultdict

from ..wire import require_u32_keys
from .export_scan import ordered_round_starts

COUNTS = ("roundStarted events without a round number", "money component actors without a player",
          "money rows before the first round", "start money carried from an earlier round",
          "end money before rewards carried from an earlier round", "overtime credit resets without switchTeams",
          "Money writes excluded from money_low as the side-switch credit reset",
          "end money with an untyped last Money write", "end money without a Money write",
          "end money equals the last Money write", "end money differs from the last Money write")


def _clock(write):
    time, packet = write[:2]
    return time, -1 if packet is None else packet


class Rounds:
    def __init__(self, source, counts):
        markers, switches = [], []
        for i, row in source.events(("roundStarted", "switchTeams"), ("group", "time1", "word0")):
            require_u32_keys(i, row, "events", "time1")
            if row["group"] == "switchTeams":
                switches.append(row["time1"])
            else:
                markers.append((row["time1"], row["word0"]))
        self.starts, self.numbers, self.indices = [], [], {}
        for i, (stamp, n) in enumerate(ordered_round_starts(markers)):
            self.starts.append(stamp)
            self.numbers.append(n)
            if n is None:
                counts["roundStarted events without a round number"] += 1
            else:
                self.indices[n] = i if n not in self.indices else None
        self.resets = {}
        for stamp in sorted(switches, reverse=True):
            self.resets[self.index(stamp)] = stamp

    def index(self, stamp):
        return bisect_right(self.starts, stamp) - 1

    def switched(self, index, stamp):
        return index in self.resets and stamp >= self.resets[index]


class Balances:
    def __init__(self, rounds, evidence, subjects, counts):
        self.rounds, self.before, self.counts = rounds, evidence.before, counts
        self.writes = defaultdict(list)
        for player, rows in evidence.money.items():
            if player not in subjects:
                counts["money component actors without a player"] += 1
                continue
            for time, packet, member, value in rows:
                index = rounds.index(time)
                counts["money rows before the first round"] += index < 0
                if member == "Money" and rounds.switched(index, time):
                    counts["Money writes excluded from money_low as the side-switch credit reset"] += 1
                self.writes[player, member, index].append((time, packet, value))
        for sequence in self.writes.values():
            sequence.sort(key=_clock)
        self.overtime = set()
        for (player, member, i), writes in self.writes.items():
            if i < 0 or member != "StartOfRoundMoney":
                continue
            following = self.writes.get((player, member, i + 1))
            if following and following[0][2] == 5000:
                grants = {w[:2] for w in self.writes.get((player, "TotalMoneyGranted", i), ()) if w[2] == 5000}
                for t, p, value in writes:
                    if value == 0 and p is not None and (t, p) in grants and not rounds.switched(i, t):
                        self.overtime.add((player, t, p))
        counts["overtime credit resets without switchTeams"] = len(self.overtime)

    def _reset(self, player, time, packet):
        return ((player, time, packet) in self.overtime
                or self.rounds.switched(self.rounds.index(time), time))

    def _changes(self, player, name, index):
        prior = None
        for n in range(index - 1, -2, -1):
            if earlier := self.writes.get((player, name, n)):
                prior = earlier[-1]
                break
        current = self.writes.get((player, name, index), ())
        observed = [w for w in current if not self._reset(player, *w[:2])]
        return prior, observed

    def fill(self, row, actor, player, number):
        index = self.rounds.indices.get(number)
        if index is None:
            return
        # Compare a pre-reward observation with its own clock, even for
        # records having no unambiguous player component.
        earlier = [w for w in self.before.get(actor, ()) if self.rounds.index(w[0]) <= index]
        if earlier:
            latest = sorted(earlier, key=_clock)[-1]
            row["end_money_before_rewards"] = latest[2]
            self.counts["end money before rewards carried from an earlier round"] += latest[0] < self.rounds.starts[index]
        if player is None:
            return
        prior, current = self._changes(player, "StartOfRoundMoney", index)
        start = current[-1] if current else prior
        if start and (start[2] != 0 or not self._reset(player, *start[:2])):
            row["start_money"] = start[2]
            self.counts["start money carried from an earlier round"] += not current
        prior, current = self._changes(player, "TotalMoneyGranted", index)
        if grant := (current[-1] if current else prior):
            row["total_money_granted"] = grant[2]
        prior, current = self._changes(player, "Money", index)
        if all(w[2] is not None for w in current):
            amounts = (row["start_money"], prior and prior[2], *(w[2] for w in current))
            row["money_low"] = min((v for v in amounts if v is not None), default=None)
        if row["end_money"] is not None:
            # A reset is still visible to the final RoundInfos comparison.
            all_changes = self.writes.get((player, "Money", index))
            if not all_changes:
                key = "end money without a Money write"
            elif all_changes[-1][2] is None:
                key = "end money with an untyped last Money write"
            elif row["end_money"] == all_changes[-1][2]:
                key = "end money equals the last Money write"
            else:
                key = "end money differs from the last Money write"
            self.counts[key] += 1
