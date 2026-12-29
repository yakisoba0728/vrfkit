"""Replay normalized candidate observations in one packet and clock domain."""

from __future__ import annotations

from collections import Counter

from .mode_evidence import FINISH, Refusal, ensure, fields, items, number, same


class Timeline:
    """Unobserved scores stay unknown until a write in the current epoch."""

    def __init__(self, provenance: dict, *, snapshot: bool) -> None:
        self.snapshot = snapshot
        self.mode = provenance["ruleset"]
        self.custom = provenance["queue"] == "custom"
        self.rules = provenance["rules"]
        self.roster = provenance["units"]
        self.counts: Counter[str] = Counter()
        self.scores: list[int | None] = [None for _ in range(max(self.roster) + 1)]
        self.phase: str | None = None
        self.remaining: int | None = None
        self.epoch = 0
        self.paused = False
        self.flags: list[int] | None = None
        self.controllers: dict[int, int] = {}
        self.bodies: dict[int, int] = {}
        self.dead: dict[int, int] = {}
        self.played: set[int] = set()
        self.used_bodies: set[int] = set()
        self.last_death_ms: int | None = None
        self.stage: dict[int, int] = {}
        self.advance_ms: dict[int, int] = {}
        self.credit: dict[int, int] = {}
        self.loadout: dict[int, int] = {}
        self.finish: str | None = None
        self.winners: list[int] = []

    def _unit(self, value: int) -> int:
        ensure(number(value) < len(self.scores), "scoring_unit")
        return value

    def _player(self, value: int) -> int:
        ensure(number(value) in self.controllers, "roster")
        return value

    def _join(self, args: list) -> None:
        player, unit, controller = items(args, 3)
        ensure(number(player) < len(self.roster) and self._unit(unit) == self.roster[player], "roster")
        ensure(
            player not in self.controllers and number(controller, minimum=1) not in self.controllers.values(),
            "controller",
        )
        self.controllers[player] = controller

    def _spawn(self, args: list) -> None:
        player, body = items(args, 2)
        ensure(
            self._player(player) not in self.bodies and number(body, minimum=1) not in self.used_bodies,
            "spawn",
        )
        if player in self.dead:
            ensure(self.rules.get("spawn") != "round" or self.dead[player] < self.epoch, "spawn_restriction")
            self.counts["respawn"] += 1
            if self.flags == [0, 0, 1]:
                self.counts["modified_respawn"] += 1
            del self.dead[player]
        self.played.add(player)
        self.used_bodies.add(body)
        self.bodies[player] = body
        self.loadout.pop(player, None)

    def _death(self, args: list, time_ms: int) -> None:
        player, body, killer, assist = items(args, 4)
        ensure(self.bodies.get(self._player(player)) == number(body, minimum=1), "death")
        if killer is not None:
            self._player(killer)
        if killer in (None, player):
            ensure(assist is None, "assist")
            self.counts["self_or_environment"] += 1
        elif self.roster[killer] == self.roster[player]:
            ensure(assist is None, "assist")
            self.counts["same_unit_death"] += 1
        else:
            self.counts["kills"] += 1
            if assist is not None:
                ensure(
                    self._player(assist) not in (player, killer)
                    and self.roster[assist] == self.roster[killer],
                    "assist",
                )
                self.counts["assists"] += 1
        del self.bodies[player]
        self.dead[player] = self.epoch
        self.counts["simultaneous"] += int(time_ms == self.last_death_ms)
        self.last_death_ms = time_ms

    def _score(self, args: list) -> int | None:
        unit, value = items(args, 2)
        old = self.scores[self._unit(unit)]
        number(value)
        ensure(old is None or value >= old, "implicit_reset")
        self.scores[unit] = value
        self.counts["explicit_zero"] += int(value == 0)
        self.counts["live_change"] += int(self.phase == "live" and old is not None and old < value)
        return None if old is None else value - old

    def _clock(self, op: str, args: list) -> None:
        value = number(items(args, 1)[0])
        if op == "clock":
            if self.remaining is None or value > self.remaining:
                raise Refusal("clock")
            ensure(not self.paused or value == self.remaining, "paused_clock")
            self.counts["clock_change"] += int(self.phase == "live" and value < self.remaining)
        elif op == "reset":
            ensure(self.phase is not None, "reset")
            self.counts["warmup_reset"] += int(self.phase == "warmup" and any(self.scores))
            self.counts["modified_restore"] += int(self.flags == [0, 1, 0])
            self.epoch += 1
            self.scores = [None] * len(self.scores)
            self.credit.clear()
            self.stage.clear()
            self.advance_ms.clear()
        else:
            start = self.phase is None and (self.snapshot or op == "warmup")
            ensure(start or (self.phase == "warmup" and op == "live"), "transition")
            self.phase = op
        self.remaining = value

    def _pause(self, args: list) -> None:
        pause = bool(number(items(args, 1)[0], maximum=1))
        ensure(self.phase and pause != self.paused, "pause")
        if self.custom:
            ensure(self.flags == [1, 0, 0], "modifier")
            self.counts["modified_pause"] += int(not pause)
        self.paused = pause

    def _modifiers(self, args: list) -> None:
        ensure(self.custom, "modifier")
        changed = [number(bit, maximum=1) for bit in items(args, 3)]
        if self.flags is None:
            ensure(self.snapshot or not any(changed), "modifier_baseline")
        else:
            ensure(sum(a != b for a, b in zip(changed, self.flags, strict=True)) == 1, "modifier_change")
        ensure(not self.paused and sum(changed) <= 1, "modifier_change")
        self.flags = changed

    def _progress(self, op: str, args: list, time_ms: int) -> None:
        key, value = items(args, 2)
        number(value)
        if op == "stage":
            previous = self.stage.get(self._unit(key))
            ensure(
                value <= self.rules.get("last_stage", value) and (previous is None or value >= previous),
                "stage",
            )
            if previous is not None and value > previous:
                threshold = self.rules.get("threshold")
                if threshold is not None:
                    ensure(
                        any(self.roster[p] == key and c >= threshold for p, c in self.credit.items()),
                        "threshold",
                    )
                self.advance_ms[key] = time_ms
                self.counts["advance"] += 1
            self.stage[key] = value
            return
        unit = self.roster[self._player(key)]
        if op == "credit":
            ensure(self.credit.get(key, 0) <= value, "credit")
            self.credit[key] = value
            return
        if self.mode == "Skirmish":
            ensure(key in self.bodies and value == self.rules["loadout"], "loadout")
        if key in self.loadout and self.loadout[key] != value and unit in self.advance_ms:
            self.counts["weapon_change"] += 1
            self.counts["delayed_equip"] += int(self.advance_ms[unit] < time_ms)
        self.loadout[key] = value

    def _final_scores(self) -> list[int]:
        scores = [n for n in self.scores if n is not None]
        ensure(len(scores) == len(self.scores), "winner")
        return scores

    def _finish(self, args: list) -> None:
        ensure(not self.snapshot and self.phase == "live" and args and args[0] in FINISH, "completion")
        reason = args[0]
        winners = list(map(self._unit, args[1:]))
        scores = self._final_scores()
        ensure((reason == "draw") == (not winners) and len(set(winners)) == len(winners), "winner")
        limit = self.rules.get("limit")
        if reason == "time":
            ensure(self.remaining == 0, "clock")
            ensure(limit is None or max(scores) < limit, "limit")
        elif reason == "score" and limit is not None:
            ensure(all(scores[unit] >= limit for unit in winners), "limit")
        elif reason == "stage":
            ensure(
                "last_stage" in self.rules
                and all(self.stage.get(i) == self.rules["last_stage"] for i in winners),
                "stage",
            )
        if self.mode == "Skirmish":
            ensure(reason in ("draw", self.rules["victory"]), "variant")
            ensure(self.loadout.keys() == self.played, "loadout")
            if reason == "elimination":
                ensure(
                    len(winners) == 1 and set(winners) == {self.roster[p] for p in self.bodies}, "elimination"
                )
        if self.mode in ("Team Deathmatch", "Deathmatch"):
            ensure(reason in ("score", "time", "draw"), "completion")
            top = max(scores)
            leaders = [unit for unit, score in enumerate(self.scores) if score == top]
            ensure(len(leaders) > 1 if reason == "draw" else leaders == winners, "winner")
            self.counts["tied"] += int(len(set(self.scores)) < len(self.scores))
        self.winners = winners
        self.finish = reason
        self.counts["finish_" + reason] += 1

    def apply(self, row: dict) -> None:
        op, args, time_ms = row["op"], row["args"], row["t"]
        if self.custom and not self.snapshot and self.flags is None:
            ensure(op == "modifiers", "modifier_baseline")
        ensure(self.finish is None and (not self.paused or op in ("clock", "pause")), "clock")
        if op not in ("warmup", "live", "clock", "reset", "pause", "modifiers", "join"):
            ensure(self.phase, "transition")
        change = None
        match op:
            case "warmup" | "live" | "clock" | "reset":
                self._clock(op, args)
            case "pause":
                self._pause(args)
            case "modifiers":
                self._modifiers(args)
            case "join":
                self._join(args)
            case "disconnect":
                player = self._player(items(args, 1)[0])
                self.bodies.pop(player, None)
                del self.controllers[player]
            case "spawn":
                self._spawn(args)
            case "death":
                self._death(args, time_ms)
            case "score":
                change = self._score(args)
            case "stage" | "credit" | "equip":
                self._progress(op, args, time_ms)
            case "orb":
                ensure(self._player(items(args, 1)[0]) in self.bodies, "orb")
            case _:
                ensure(op == "finish", "window")
                self._finish(args)
        ensure(row["delta"] == change, "delta")
        self.counts[op] += 1

    def compare(self, reported: dict, truth: dict) -> Counter[str]:
        """Reconcile the reader pair with independent observations, including ties."""
        fields(reported, "scores winners ranking finish", "outcome")
        fields(truth, "source scores winners ranking finish", "truth")
        ensure(truth["source"] in ("scoreboard", "recorded_events"), "truth")
        if self.snapshot:
            ensure(self.phase and self.counts["score"], "incomplete_snapshot")
        else:
            required = ("warmup", "live", "live_change", "clock_change", "join", "spawn", "finish")
            ensure(all(self.counts[key] for key in required), "incomplete")
            ensure(len(self.played) == len(self.roster), "roster")
        ranks = []
        if not self.snapshot and self.mode == "Deathmatch":
            scores = self._final_scores()
            ranks = [1 + sum(other > value for other in scores) for value in scores]
        outcome = {"scores": self.scores, "winners": self.winners, "ranking": ranks, "finish": self.finish}
        ensure(same(outcome, reported), "outcome")
        ensure(same(outcome, {key: truth[key] for key in outcome}), "holdout")
        return self.counts
