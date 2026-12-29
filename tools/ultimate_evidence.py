"""Opt-in main-stream ultimate evidence and independent reward and hold queries.

`build(export)` returns a History. The default arithmetic starts at the first
observed pair. `step.conditional` exposes the separate assumed-zero calculation.
A gate is an association of observations, never an exclusive cause or a receipt
from the point counter. Physical offsets and player keys are private to the input.
"""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path
from typing import NamedTuple

import combat_evidence
import combat_stream
import extract_ultimate_balance as balance
from inventory_slots import BUILDS
import ultimate_orbs as orbs
import ultimate_rewards as rewards
import ultimate_signals as signals
from wire_bits import event_rows

# Versioned rule inputs on the measured Bomb and Swiftplay paths, independent of arithmetic.
_COSTS = {stem: n for n, names in (
    (7, "Cable Gumshoe Mage Phoenix Pine Rift Sequoia Thorne Vampire Wraith"),
    (8, "AggroBot BountyHunter Breach Clay Deadeye Grenadier Guide Hunter Iris Nox Paprika Sarge "
        "Smonk Sprinter Stealth Terra Wushu"),
    (9, "Cashew Killjoy Pandemic")) for stem in names.split()}


def modeled_cost(build, mode, stem):
    """Return a scoped rule input, with no fallback to an observed maximum."""
    if build not in BUILDS or mode not in orbs.GAME:
        return None
    version = build.removeprefix("++Ares-Core+release-").removeprefix("china-")
    if stem == "Breach" and version < "11.08":
        return 9
    if (stem == "Phoenix" and version < "13.02") or (stem == "Vampire" and version < "12.02"):
        return 6
    return _COSTS.get(stem)


class Change(NamedTuple):
    delta: int
    acquired: int
    removed: int

    @property
    def mixed(self):
        return self.acquired > 0 and self.removed > 0

    @classmethod
    def read(cls, record):
        if record["status"] == "decoded" and record["held_delta"] is not None:
            return cls(record["held_delta"], record["grant"], record["removed"])
        return None


class Observation(NamedTuple):
    player: int
    time_ms: int
    first_row: int
    last_row: int
    packet_id: int
    held: int | None
    acquired: int | None
    held_present: bool
    acquired_present: bool
    measured: Change | None
    conditional: Change | None
    status: str
    conditional_status: str | None = None

    @classmethod
    def read(cls, measured, conditional):
        m = measured
        return cls(m["actor_net_guid"], m["time_ms"], m["first_row_ordinal"], m["last_row_ordinal"],
                   m["first_packet_id"], m["held"], m["acquired"], m["held_present"], m["acquired_present"],
                   Change.read(m), Change.read(conditional), m["status"], conditional["status"])


class Match(NamedTuple):
    """All unmixed rises through 500 ms and a descriptive first-candidate comparison."""
    prior: Observation | None
    cost: int | None
    candidates: tuple[Observation, ...]
    first: Observation | None
    delay_ms: int | None

    @property
    def at_cap(self):
        return self.prior.held == self.cost if self.prior and self.cost is not None else None


class Pulse(NamedTuple):
    edit: rewards.Edit
    comparison: Match


class Pickup(NamedTuple):
    receipt: orbs.Collection
    comparison: Match


class Reset(NamedTuple):
    kind: str
    switch_event: int
    switch_ms: int
    transition_row: int
    starts: int
    next_start: int | None
    reward_row: int
    missing_player: bool


@dataclass(frozen=True, slots=True)
class Step:
    observation: Observation
    phase: int | None
    round_number: int | None
    cost: int | None
    reset: Reset | None
    actions: tuple[signals.Action, ...]
    pulses: tuple[Pulse, ...]
    markers: tuple[signals.Marker, ...]
    life: tuple[signals.Life, ...]
    possession: signals.Return | None
    near_use_events: tuple[int, ...]
    span_starts: tuple[int, ...]
    casts: tuple[signals.Cast, ...]
    grant_pattern: str | None
    debit_pattern: str | None
    action_gate: str | None
    statistic: str | None
    reset_span_start: int | None = None

    @property
    def measured(self):
        return self.observation.measured

    @property
    def conditional(self):
        return self.observation.conditional

    @property
    def debit_with_reset(self) -> str | None:
        """Refine an unclassified debit with the immediately preceding reset span."""
        if self.debit_pattern == "Other" and self.reset_span_start is not None:
            return "ResetThenBuy"
        return self.debit_pattern

    @property
    def measured_gate(self):
        return self.action_gate if self.measured else None


class Totals(NamedTuple):
    """Arithmetic over the selected point observations, independent of any attribution."""
    conditional_zero: bool
    observations: int
    baselines: int
    invalid: int
    changes: int
    granted: int
    removed: int
    mixed: int
    flat_mixed: int

    @property
    def net(self) -> int:
        return self.granted - self.removed

    @classmethod
    def from_entries(cls, entries, *, conditional_zero=False) -> Totals:
        """Keep each original baseline, including one from a previous round."""
        observations = baselines = invalid = changes = 0
        granted = removed = mixed = flat_mixed = 0
        for step in entries:
            observations += 1
            o = step.observation
            status = (o.conditional_status or o.status) if conditional_zero else o.status
            change = o.conditional if conditional_zero else o.measured
            if status != "decoded":
                invalid += 1
            elif change is None:
                baselines += 1
            else:
                changes += 1
                granted += change.acquired
                removed += change.removed
                mixed += int(change.mixed)
                flat_mixed += int(change.mixed and change.delta == 0)
        return cls(conditional_zero, observations, baselines, invalid, changes,
                   granted, removed, mixed, flat_mixed)


class RewardDetail(NamedTuple):
    """Additional multi-action or delayed evidence for a point step, independent of its gate."""
    kind: str
    pulses: tuple[Pulse, ...]
    initial_stat: bool
    delay_ms: int | None = None


class RespawnEvidence(NamedTuple):
    """One rise with a reset and a respawn increment. A prior death alone is not a grant."""
    reset: signals.Life
    change: signals.Marker
    prior_death: signals.Action | None
    death_reward: Pulse | None
    possession: signals.Return | None


@dataclass(frozen=True, slots=True)
class History:
    steps: tuple[Step, ...]
    edits: tuple[rewards.Edit, ...]
    retirements: tuple[rewards.Retirement, ...]
    pulses: tuple[Pulse, ...]
    orbs: orbs.Evidence
    pickups: tuple[Pickup, ...]
    streaks: tuple[rewards.Streak, ...]
    actions: tuple[signals.Action, ...]
    markers: tuple[signals.Marker, ...]
    returns: tuple[signals.Return, ...]
    life: tuple[signals.Life, ...]
    casts: tuple[signals.Cast, ...]
    uses: tuple[dict, ...]
    spans: tuple[dict, ...]
    refused: tuple[int, ...]
    reward_windows: int
    transmitted_words: int
    zero_words: int
    combat_checked: bool
    ability_rules: tuple[signals.AbilityRule, ...] = ()

    def matching_pulses(self, index: int):
        """All equal first matches, including shared matches and repeated slots."""
        if type(index) is int and 0 <= index < len(self.steps):
            s = self.steps[index]
            yield from (p for p in s.pulses if p.comparison.first == s.observation)

    def matching_pickups(self, index: int):
        """Paired receipts whose first eligible balance change matches this step."""
        if type(index) is int and 0 <= index < len(self.steps):
            o = self.steps[index].observation
            yield from (p for p in self.pickups if p.comparison.first == o)

    def reward_detail(self, index: int) -> RewardDetail | None:
        """Check two near actions or a later edit without widening the first-rise window."""
        if type(index) is not int or not 0 <= index < len(self.steps):
            return None
        step = self.steps[index]
        o, c = step.observation, step.conditional
        if not c or c.removed or c.acquired not in (1, 2) or step.action_gate is not None:
            return None
        ms = o.time_ms
        near = [a for a in step.actions if 0 <= ms - a.time_ms <= 50]
        if not 1 <= len(near) <= 2 or any(a.witness_ms != ms or a.player != o.player or a.event is None
                                         for a in near):
            return None
        initial = False
        for role in {a.role for a in near}:
            check = _statistic(step.markers, ms, role, sum(a.role == role for a in near))
            if check is None:
                return None
            initial |= check == "initial_stat"

        # Only the immediately preceding step may supply this association.
        # Other players' clocks and balance rows cannot change this test.
        if len(near) == 1:
            if step.pulses or c.acquired != 1 or near[0].role == "O":
                return None
            p = _one(p for p in self.pulses if p.comparison.prior == o
                     and 0 < p.edit.at.time_ms - ms <= 1000)
            if (not p or p.comparison.candidates or p.edit.prior_slot is not None
                    or p.edit.binding.player != o.player
                    or p.edit.amount != 1 or p.edit.role != near[0].role
                    or p.edit.at.row <= o.last_row or p.edit.at.packet_id < o.packet_id):
                return None
            return RewardDetail("LateEdit", (p,), initial, p.edit.at.time_ms - ms)

        if near[0].event == near[1].event:
            return None
        if any(p.edit.prior_slot is not None or p.edit.at.time_ms != ms or p.edit.binding.player != o.player
               or not p.comparison.candidates or p.comparison.candidates[0] != o for p in step.pulses):
            return None
        def at_cap(p):
            prior = p.comparison.prior
            return (prior is not None and step.cost is not None
                    and p.comparison.cost == step.cost == o.held and prior.held == step.cost - 1)

        roles = {a.role for a in near}
        if roles == {"K", "D"} and len(step.pulses) == 2:
            k, d = sorted(step.pulses, key=lambda p: p.edit.role != "K")
            if (k.edit.role, d.edit.role, k.edit.amount, d.edit.amount) == ("K", "D", 1, 1):
                if c.acquired == 2:
                    return RewardDetail("KillAndDeath", (k, d), initial)
                if at_cap(k) and at_cap(d) and k.comparison.prior == d.comparison.prior:
                    return RewardDetail("KillAndDeathAtCap", (k, d), initial)
        if roles == {"K"} and c.acquired == 1 and len(step.pulses) == 1:
            p, = step.pulses
            if p.edit.role == "K" and p.edit.amount == 2 and at_cap(p):
                return RewardDetail("DoubleKillAtCap", (p,), initial)
        return None

    def reward_details(self):
        for i, step in enumerate(self.steps):
            if detail := self.reward_detail(i):
                yield step, detail

    def respawn_evidence(self, index: int) -> RespawnEvidence | None:
        """Check the same body at the prior life boundary without changing the action gate."""
        if type(index) is not int or not 0 <= index < len(self.steps):
            return None
        e = self.steps[index]
        if e.conditional != Change(1, 1, 0):
            return None
        o = e.observation
        reset = _one(l for l in e.life if l.caster is None)
        if not reset:
            return None
        change = _one(m for m in e.markers if m.kind == "respawn" and m.at.actor == reset.body)
        if not change or change.previous is None or change.value != change.previous + 1:
            return None
        first = min(o.first_row, reset.at.row, change.at.row)
        prior = max((l.last_row for l in self.life if l.player == o.player and l.at.time_ms < o.time_ms
                     and l.last_row < first), default=-1)
        death = _one(a for a in self.actions if a.player == o.player and a.role == "D" and a.event is not None
                     and a.witness_ms < o.time_ms and a.last_row < first and a.first_row > prior)
        if death and death.victim_pawn != reset.body:
            death = None
        reward = _one(p for p in e.pulses if p.edit.binding.player == o.player and p.edit.role == "D"
                      and p.edit.at.time_ms == o.time_ms and p.edit.amount == 1)
        possession = e.possession if e.possession and e.possession.body.actor == reset.body else None
        return RespawnEvidence(reset, change, death, reward, possession)

    def respawns(self):
        for i, step in enumerate(self.steps):
            if evidence := self.respawn_evidence(i):
                yield step, evidence

    def for_player(self, player):
        return (s for s in self.steps if s.observation.player == player)

    def for_round(self, number: int):
        return (s for s in self.steps if s.round_number == number)

    def totals(self, *, conditional_zero=False) -> Totals:
        return Totals.from_entries(self.steps, conditional_zero=conditional_zero)

    def streaks_for(self, game: int):
        """One observation per packet with either loss-streak property."""
        return (s for s in self.streaks if s.game == game)

    def streak_writes(self):
        return (s for s in self.streaks if s.streak_present and s.streak is not None)

    def recipient_writes(self):
        """Includes explicit clears. A carried team is never a new recipient write."""
        return (s for s in self.streaks if s.team_present and s.team is not None)

    def changes(self, *, conditional_zero=False):
        """Yield each arithmetic change with the observation that supports it."""
        for step in self.steps:
            change = step.conditional if conditional_zero else step.measured
            if change is not None:
                yield step, change

    def unattributed_grants(self):
        """Positive conditional changes without an identified action or reset."""
        return (s for s, c in self.changes(conditional_zero=True)
                if c.acquired and s.grant_pattern in (None, "BalanceFill", "Respawn"))

    def use_markers(self):
        return (e for e in self.uses if e.get("payload_index") == 0)

    def reward_life(self, actor, slot, first_row):
        return (e for e in self.edits if (e.at.actor, e.slot, e.first_row) == (actor, slot, first_row))


def _one(items):
    first = next(items, None)
    return first if next(items, None) is None else None


def compare(series, time_ms, amount, cost, *, after=None):
    """The prior balance is strictly earlier, even when the edit row follows a point write."""
    start = bisect_left(series, time_ms, key=lambda s: s.time_ms)
    stop = bisect_right(series, time_ms + 500, key=lambda s: s.time_ms)
    prior = series[start - 1] if start and series[start - 1].status == "decoded" else None
    candidates = tuple(s for s in series[start:stop]
                       if s.conditional and s.conditional.delta > 0 and not s.conditional.removed
                       and (after is None or s.first_row > after))
    first = candidates[0] if candidates and candidates[0].conditional.delta == amount else None
    return Match(prior, cost, candidates, first, first.time_ms - time_ms if first else None)


def _statistic(markers, ms, role, count):
    if role in ("K", "D"):
        stat = _one(m for m in markers if m.kind == role and m.at.time_ms == ms)
        if stat is None or stat.value - (stat.previous or 0) != count:
            return None
        if stat.previous is None:
            return "initial_stat"
    return "prior"


def gate(step, actions, pulses, markers):
    """The same tests apply to measured and explicitly conditional observations."""
    change, ms = step.conditional, step.time_ms
    if not change or change.removed or change.delta <= 0:
        return None, None
    near = [a for a in actions if 0 <= ms - a.time_ms <= 50]
    same = [p.edit for p in pulses if p.edit.at.time_ms == ms]
    roles = {a.role for a in near}
    if len(roles) != 1:
        return None, None
    role, = roles
    if role == "O":
        if (len(near) == 1 and change.delta == 1 and not same and near[0].witness_ms == ms
                and near[0].last_row < step.first_row):
            return role, "prior"
        return None, None
    if (len(same) != 1 or same[0].role != role or same[0].amount != change.delta
            or not (change.delta == 1 or role == "K" and change.delta == 2)
            or len(near) != change.delta or role != "D" and any(a.witness_ms != ms for a in near)):
        return None, None
    check = _statistic(markers, ms, role, change.delta)
    return (role, check) if check else (None, None)


def _reset(mode, step, transitions, switches, starts, edits):
    ms = step.time_ms
    at = _one(t for t in transitions if t["time_ms"] == ms and t["phase"] == 2 and t["old_phase"] != 2)
    if not at:
        return None
    earlier = bisect_left(starts, ms, key=balance.TIME)
    switch = _one((i, e) for i, e in switches if 0 < ms - e["time1"] <= 50)
    if not switch or switch[1]["word0"] != earlier - 1:
        return None
    if mode == orbs.GAME[0] and earlier >= 24:
        kind, label = "OT", "OvertimeStart"
    elif mode == orbs.GAME[0] and earlier == 12 and step.held == 0:
        kind, label = "HT", "GameStart"
    elif mode == orbs.GAME[1] and earlier == 4 and step.held == 0:
        kind, label = "HT", "RoundNumStart"
    else:
        return None
    marker = _one(e for e in edits if e.label == label and e.strategy == 0 and e.source == 0)
    if marker:
        return Reset(kind, switch[0], switch[1]["time1"], at["state_row_ordinal"], earlier,
                     at["round_event_ordinal"], marker.at.row, any(e.label == "MissingPlayer(s)" for e in edits))
    return None


def _grant(step, mode, phase, round_start, reset, markers, possession, life, earlier_death, actions):
    change, ms = step.conditional, step.time_ms
    if not change or not change.acquired:
        return None
    if reset:
        return reset.kind
    if (mode == orbs.GAME[1] and phase == 3 and round_start and round_start["round"] in (0, 4)
            and abs(round_start["time_ms"] - ms) <= 1 and not change.removed and step.held == change.acquired):
        return "Swift"
    temporary = _one(m for m in markers if m.kind == signals.TEMP)
    if temporary:
        return "TempOn" if temporary.value else "TempOff"
    if possession and earlier_death and change == Change(1, 1, 0):
        respawn = _one(m for m in markers if m.kind == "respawn" and m.at.actor == possession.body.actor)
        called = [l for l in life if l.body == possession.body.actor]
        if (respawn and respawn.previous is not None and respawn.value == respawn.previous + 1
                and sum(l.caster is None for l in called) == 1):
            if phase == 3 and all(l.caster is None for l in called):
                return "ReturnBuy"
            if phase == 4 and any(l.caster and l.caster != step.player and l.last_row < step.first_row
                                  for l in called):
                return "ReturnLive"
    if change.removed:
        return None
    close = [a.role for a in actions if ms - a.time_ms <= 50]
    wide = {a.role for a in actions}
    if set(close) == {"K", "D"}:
        return "BothKD"
    if not close and wide == {"D", "K"}:
        return "LaterDK"
    if len(set(close)) == 1:
        if close == ["K", "K"] and change.delta == 2:
            return "DoubleK"
        if close == ["O"]:
            return "OrbExact" if actions[-1].time_ms == ms else "OrbLater"
        return close[0]
    if not close and len(wide) == 1:
        role, = wide
        return "OrbLater" if role == "O" else "Later" + role
    return None


def _additional_pattern(row, phase, current, cost, markers, lives, actions, pulses):
    """An overlapping action or a balance pattern never upgrades the action gate."""
    c, ms = row.conditional, row.time_ms
    if not c or c.acquired <= 0:
        return None
    pulse = _one(p for p in pulses if p.edit.amount == c.acquired)
    death = _one(m for m in markers if m.kind == "D")
    if pulse and pulse.edit.role == "D" and death and death.value - (death.previous or 0) == c.acquired:
        if pulse.comparison.delay_ms and pulse.comparison.first == row:
            return "DelayedDeathReward"
        if (c.removed and pulse.edit.at.time_ms == ms
                and _one(a for a in actions if a.role == "D" and a.witness_ms == ms)):
            return "MixedDeath"
    if c.removed:
        return None
    if pulse and pulse.edit.at.time_ms == ms and len({a.role for a in actions if ms - a.time_ms <= 50}) > 1:
        direct = _one(a for a in actions if a.witness_ms == ms and ms - a.time_ms <= 50)
        if direct and direct.role == pulse.edit.role:
            return "Overlap" + direct.role
    if phase == 3 and current and c == Change(1, 1, 0):
        call = _one(l for l in lives if l.caster is None)
        marker = _one(m for m in markers if m.kind == "respawn")
        if (call and marker and marker.at.actor == call.body and marker.previous is not None
                and marker.value == marker.previous + 1):
            return "Respawn"
    if (not actions and not pulses and not markers and not lives and cost is not None
            and row.held == cost and 0 < c.acquired <= cost):
        return "BalanceFill"
    return None


def _reset_span(timeline, ms, spans):
    # Require adjacent phase 2 and 3 transitions, with the flag ending exactly
    # on the reset. Keep this out of the +/-50 ms active evidence window.
    n = bisect_right(timeline.transitions, ms, key=balance.TIME)
    if n >= 2:
        reset, buy = timeline.transitions[n-2:n]
        if reset["phase"] == 2 and buy["phase"] == 3 and buy["time_ms"] == ms:
            return _one(s for s in spans if s["end_ms"] == reset["time_ms"])
    return None


def _debit(step, phase, round_start, reset, markers, spans, near, same_round, casts):
    if not step.conditional or step.conditional.removed <= 0:
        return None
    if reset:
        return reset.kind
    ms = step.time_ms
    ends = [s for s in spans if s["end_ms"] == ms]
    if phase == 2 and ends:
        return "OtherReset"
    if any(m.kind == signals.TEMP and m.value is False for m in markers):
        return "Recast"
    if near:
        return "NearUse"
    if any(s["end_ms"] is not None and 0 <= ms - s["end_ms"] <= 50
           and any(i in same_round for i in s["event_row_ordinals"]) for s in spans):
        return "FlagEnd"
    if any(s["start_ms"] == ms for s in spans):
        return "FlagStart"
    if same_round:
        return "OtherUse"
    if ends and phase == 3 and round_start and abs(round_start["time_ms"] - ms) <= 1:
        return "CrossEnd"
    return "CastOnly" if casts else "Other"


def _index(records, key):
    result = defaultdict(list)
    for record in records:
        result[key(record)].append(record)
    return result


def _cost(roster, mode, player, at):
    row = dict(time_ms=at.time_ms, packet_id=at.packet_id)
    body = roster.current_body(player, row, at.row)
    if body:
        path = roster.actors.at(body["character_net_guid"], row)["class_path"]
        if path in signals.DIRECT:
            return modeled_cost(roster.build, mode, path.split("/")[3])
    # A disconnected state can still receive a reset. Price it only if all
    # earlier reciprocal body witnesses agree on one exact measured agent.
    stems = set()
    for ordinal, ms, packet, pawn in roster.history.get((player, balance.SPAWN), ()):
        if ordinal >= at.row or not pawn or ms > at.time_ms or packet > at.packet_id:
            continue
        for index, time, pid, state in roster.history.get((pawn, "PlayerState"), ()):
            if index >= at.row or state != player or time > at.time_ms or pid > at.packet_id:
                continue
            clock = dict(time_ms=max(ms, time), packet_id=max(packet, pid))
            witness = roster.body(pawn, clock, max(ordinal, index) + 1)
            if witness and witness["player_state_net_guid"] == player:
                path = roster.actors.at(pawn, clock)["class_path"]
                if path not in signals.DIRECT:
                    return None
                stems.add(path.split("/")[3])
    return modeled_cost(roster.build, mode, next(iter(stems))) if len(stems) == 1 else None


def _steps(observations, reader, mode, timeline, starts, switches, pulses, actions, life, casts, uses, spans):
    rewards_at = _index(reader.rewards.fold.edits, lambda e: (e.binding.player, e.at.time_ms))
    markers_at = _index(reader.markers, lambda m: (m.player, m.at.time_ms))
    lives_at = _index(life, lambda l: (l.player, l.at.time_ms))
    returned = _index(reader.returns, lambda r: r.player)
    player_actions = _index(actions, lambda a: a.player)
    player_uses = _index((e for e in uses if e.get("payload_index") == 0), lambda e: e["player_state_net_guid"])
    active = _index(spans, lambda s: s["actor_net_guid"])
    abilities = _index(casts, lambda c: (c.player, c.round_number))
    linked = defaultdict(list)
    for pulse in pulses:
        if pulse.comparison.first:
            linked[pulse.comparison.first.first_row].append(pulse)
        if not pulse.comparison.first or pulse.comparison.delay_ms:
            linked[pulse.edit.binding.player, pulse.edit.at.time_ms].append(pulse)

    for row in observations:
        player, ms = key = row.player, row.time_ms
        current = _one(s for s in starts if abs(s["time_ms"] - ms) <= 1)
        n = bisect_right(starts, ms, key=balance.TIME)
        label = current or (starts[n - 1] if n else None)
        number = label and label["round"]
        phase = balance._phase(timeline, ms)
        reset = _reset(mode, row, timeline.transitions, switches, starts, rewards_at.get(key, ()))
        markers, lives = tuple(markers_at.get(key, ())), tuple(lives_at.get(key, ()))
        position = rewards.Position(row.first_row, ms, row.packet_id, player)
        cost = _cost(reader.roster, mode, player, position)
        recent = tuple(a for a in player_actions[player] if 0 <= ms - a.time_ms <= 500)
        possession = _one(r for r in returned[player] if 0 <= ms - r.body.time_ms <= 500)
        died = possession and any(a.role == "D" and a.time_ms <= possession.form.time_ms
                                  and (number is None or number <= 1 or a.time_ms >= starts[number-1]["time_ms"])
                                  for a in player_actions[player])
        matches = tuple(linked.get(row.first_row, [])) + tuple(linked.get(key, []))
        near = tuple(u["event_row_ordinal"] for u in player_uses[player] if 0 <= ms - u["time_ms"] <= 50)
        same_round = {u["event_row_ordinal"] for u in player_uses[player]
                      if number is not None and bisect_right(starts, u["time_ms"], key=balance.TIME) == number + 1}
        flag = tuple(s for s in active[player] if s["start_ms"] <= ms + 50 and
                     (s["end_ms"] is None or ms <= s["end_ms"] + 50))
        observed = tuple(abilities.get((player, number), ()))
        grant = _grant(row, mode, phase, current, reset, markers, possession, lives, died, recent)
        debit = _debit(row, phase, current, reset, markers, flag, near, same_round, observed)
        # Some sudden-death transitions carry OvertimeStart but no team switch.
        # Preserve this lower-strength observation without inventing a switch.
        if (not reset and phase == 2 and row.conditional and any(
                e.label == "OvertimeStart" and e.source == 0 and e.strategy == 0
                for e in rewards_at.get(key, ()))):
            if row.conditional.acquired:
                grant = "OvertimeMarker"
            if row.conditional.removed:
                debit = "OvertimeMarker"
        if grant is None:
            grant = _additional_pattern(row, phase, current, cost, markers, lives, recent, matches)
        previous = None
        if debit == "Other" and current and phase == 3:
            previous = _reset_span(timeline, ms, active[player])
        role, statistic = gate(row, recent, matches, markers)
        yield Step(row, phase, number, cost, reset, recent, matches, markers, lives, possession, near,
                   tuple(s["start_row_ordinal"] for s in flag), observed, grant, debit, role, statistic,
                   previous and previous["start_row_ordinal"])


def build(directory: Path | str, *, with_combat=True) -> History:
    """Replay checked main-stream evidence. Skip the combat pass to withhold K and D associations."""
    directory = Path(directory)
    roster = combat_stream.roster(directory)
    reader = signals.Reader(roster)
    phases, writes = reader.read(directory)
    events = list(event_rows(directory))
    starts = balance.Rounds(events).starts
    timeline = balance.phase_clocks.Timeline(phases, starts)
    switches = [(i, e) for i, e in enumerate(events)
                if balance.event_candidate(e, "switchTeams") and not balance.event_issue(e, "switchTeams")]
    mode = _one(o["class_path"] for o in roster.actors.opens.values() if o["class_path"] in orbs.GAME)
    measured = balance.steps(writes, basis="first_write")
    conditional = list(balance.steps(writes))
    observations = [Observation.read(m, c) for m, c in zip(measured, conditional, strict=True)]
    histories = _index(observations, lambda r: r.player)
    balances = balance.History(writes, conditional)
    uses = list(balance._uses(roster, balances, events, timeline))
    balance.group_payloads(events, uses)
    spans = tuple(balances.spans(uses))
    life, casts = tuple(reader.life()), tuple(reader.casts())
    orb = reader.orbs.finish()
    actions = list(reader.objectives(events))
    if with_combat:
        actions.extend(signals.combat_actions(combat_evidence.build(directory)))
    pickups = []
    for receipt in orb.receipts:
        a, b = receipt.first, receipt.second
        position = rewards.Position(a.first_row, a.time_ms, a.packet_id, a.actor)
        cost = _cost(roster, mode, a.player, position)
        actions.append(signals.Action(a.player, "O", a.time_ms, None, a.time_ms, a.first_row, b.last_row))
        pickups.append(Pickup(receipt, compare(histories[a.player], a.time_ms, 1, cost, after=b.last_row)))
    actions.sort(key=lambda a: a.time_ms)
    pulses, rd = [], reader.rewards.finish()
    for edit, amount in rd.pulses():
        player = edit.binding.player
        cost = _cost(roster, mode, player, edit.at) if player else None
        pulses.append(Pulse(edit, compare(histories[player], edit.at.time_ms, amount, cost)))
    rows = _steps(observations, reader, mode, timeline, starts, switches, pulses, actions, life, casts, uses, spans)
    refused = (*reader.refused, *rd.refused, *orb.refused)
    return History(tuple(rows), rd.edits, rd.retirements, tuple(pulses), orb,
                   tuple(pickups), rd.streaks, tuple(actions), tuple(reader.markers), tuple(reader.returns),
                   life, casts, tuple(uses), spans, tuple(sorted(refused)), rd.windows, rd.transmitted_words, rd.zero_words,
                   with_combat, tuple(reader.ability_rules))
