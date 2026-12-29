"""Synthetic main-stream joins. No recorded gameplay is needed for these tests."""
from types import SimpleNamespace
from dataclasses import replace
import unittest
from unittest.mock import patch

import pyarrow as pa

import support  # noqa: F401
from ultimate_evidence import (History, Change, Observation, Pulse, Step, Totals, _debit, _grant, _reset,
                               compare, gate, modeled_cost)
import ultimate_points as points
import ultimate_orbs as orbs
import ultimate_rewards as rewards
import ultimate_signals as signals
from ultimate_rewards import Binding, Fold, Position, Reader, STREAK, TEAM
from ultimate_signals import Action, Marker, Life, Return, TEMP, objective_actions
from wire_bits import WireError


def observation(ms=200, delta=1, removed=0):
    change = Change(delta, delta + removed, removed)
    return Observation(6, ms, 40, 41, 30, 4, 12, True, True, change, change, "decoded")


def reward(fold, i, patch, ms=200):
    fold.apply(Position(i, ms, i, 4), Binding(6, 1, 6), 2, {1: patch})
    return fold.edits[-1]


def pulse(step, amount=1):
    edit = reward(Fold(), 50, {6: amount, 10: "Kill", 12: 0, 13: 0, 14: 1})
    return Pulse(edit, compare([step], 200, amount, 8))


class RewardDetails(unittest.TestCase):
    @staticmethod
    def context(roles, gain):
        o = observation(delta=gain)
        prior = observation(100)._replace(held=3, first_row=20, last_row=21)
        actions = tuple(Action(6, r, 150, i, 200, 42, 42) for i, r in enumerate(roles))
        markers = tuple(Marker(6, r, Position(44, 200, 30, 8), roles.count(r), None)
                        for r in sorted(set(roles)))
        pulses = []
        for role in sorted(set(roles)):
            n = roles.count(role)
            label, source = ("Kill", 1) if role == "K" else ("Death", 2)
            edit = reward(Fold(), 50, {6: n, 10: label, 12: n, 13: 0, 14: source})
            pulses.append(Pulse(edit, compare([prior, o], 200, n, 4)))
        step = SimpleNamespace(observation=o, conditional=o.conditional, cost=4, actions=actions,
                               markers=markers, pulses=tuple(pulses), action_gate=None)
        return SimpleNamespace(steps=[step], pulses=tuple(pulses))

    def test_two_distinct_native_events_and_stats(self):
        h = self.context("DK", 2)
        item = History.reward_detail(h, 0)
        self.assertTrue(item.initial_stat)
        self.assertEqual((item.kind, tuple(p.edit.role for p in item.pulses)), ("KillAndDeath", ("K", "D")))
        s = h.steps[0]
        self.assertEqual(gate(s.observation, s.actions, s.pulses, s.markers), (None, None))
        a, b = s.actions
        s.actions = a, replace(b, event=a.event)
        self.assertIsNone(History.reward_detail(h, 0))
        s.actions = a, b
        s.markers = s.markers[:1]
        self.assertIsNone(History.reward_detail(h, 0))
        self.assertIsNone(History.reward_detail(h, -1))

    def test_single_point_at_cap_does_not_choose_between_equal_claims(self):
        h = self.context("KD", 1)
        self.assertEqual(len(list(History.matching_pulses(h, 0))), 2)
        self.assertFalse(list(History.matching_pulses(h, -1)))
        self.assertEqual(History.reward_detail(h, 0).kind, "KillAndDeathAtCap")
        s = h.steps[0]
        self.assertEqual(gate(s.observation, s.actions, s.pulses, s.markers), (None, None))
        p, q = s.pulses
        s.pulses = p, Pulse(q.edit, q.comparison._replace(cost=5))
        self.assertIsNone(History.reward_detail(h, 0))
        h.pickups = (SimpleNamespace(comparison=p.comparison),)
        self.assertEqual(len(list(History.matching_pickups(h, 0))), 1)
        self.assertFalse(list(History.matching_pickups(h, 1)))

    def test_partial_cap_requires_one_point_of_headroom_and_agreeing_costs(self):
        h = self.context("KK", 1)
        self.assertEqual(History.reward_detail(h, 0).kind, "DoubleKillAtCap")
        s = h.steps[0]
        self.assertEqual(gate(s.observation, s.actions, s.pulses, s.markers), (None, None))
        p, = s.pulses
        c = p.comparison
        old = c.prior._replace(held=2)
        for check in (c._replace(prior=old), c._replace(cost=None), c._replace(candidates=(old, *c.candidates))):
            s.pulses = (Pulse(p.edit, check),)
            self.assertIsNone(History.reward_detail(h, 0))

    def late(self):
        h = self.context("K", 1)
        s = h.steps[0]
        p, = s.pulses
        s.pulses = ()
        h.pulses = (Pulse(replace(p.edit, at=Position(60, 1200, 60, 4), first_row=60),
                          compare([s.observation], 1200, 1, 4)),)
        return h

    def test_delayed_edit_bounds_and_preceding_step(self):
        h = self.late()
        detail = History.reward_detail(h, 0)
        self.assertEqual((detail.kind, detail.delay_ms), ("LateEdit", 1000))
        p, = h.pulses
        for ms, row, packet in ((1201, 60, 60), (1200, 41, 60), (1200, 60, 29), (200, 60, 60)):
            h.pulses = (Pulse(replace(p.edit, at=Position(row, ms, packet, 4), first_row=row), p.comparison),)
            self.assertIsNone(History.reward_detail(h, 0))
        h.pulses = (Pulse(p.edit, p.comparison._replace(prior=observation(201))),)
        self.assertIsNone(History.reward_detail(h, 0))

    def test_delayed_edit_rejects_competition_and_slot_repeats(self):
        h = self.late()
        p, = h.pulses
        witness = rewards.SlotWitness(0, Position(10, 100, 1, 4), 1)
        for pulses in ((p, p), (Pulse(p.edit, p.comparison._replace(candidates=(observation(1300),))),),
                       (Pulse(replace(p.edit, prior_slot=witness), p.comparison),)):
            h.pulses = pulses
            self.assertIsNone(History.reward_detail(h, 0))


class Arithmetic(unittest.TestCase):
    @staticmethod
    def series(pairs):
        writes = [dict(actor_net_guid=6, time_ms=i, packet_id=i, channel_index=10,
                       field_name=key, value=value, status="decoded", physical_row_ordinal=2*i + j)
                  for i, pair in enumerate(pairs, 1)
                  for j, (key, value) in enumerate(zip((points.HELD, points.ACQUIRED), pair, strict=True))
                  if value is not None]
        return [SimpleNamespace(observation=Observation.read(m, c), round_number=i//2)
                for i, (m, c) in enumerate(zip(points.steps(writes, basis="first_write"),
                                                points.steps(writes), strict=True))]

    def test_equal_sided_changes_preserve_both_legs(self):
        s = self.series([(4, 4), (None, 12), (0, None), (1, 13)])
        h = SimpleNamespace(steps=s)
        t = History.totals(h)
        self.assertEqual((t.granted, t.removed, t.mixed, t.flat_mixed, t.net), (9, 12, 1, 1, -3))
        self.assertEqual(History.totals(h, conditional_zero=True).net, 1)
        self.assertEqual(Totals.from_entries(History.for_round(h, 1)).net, -3)
        self.assertEqual(Totals.from_entries(History.for_round(h, 2)).observations, 0)

    def test_origins_have_independent_baselines_and_recover_after_rejection(self):
        s = self.series([(2, 4), (0, None), (1, 7), (0, None)])
        self.assertEqual(s[0].observation.status, "decoded")
        self.assertEqual(s[0].observation.conditional_status, "unseen_first_pair")
        self.assertEqual(s[1].observation.measured.removed, 2)
        self.assertIsNone(s[1].observation.conditional)
        zero = Totals.from_entries(s, conditional_zero=True)
        self.assertEqual((zero.observations, zero.changes, zero.baselines, zero.invalid), (4, 1, 1, 2))
        self.assertEqual(zero.net, -1)

    def test_bad_residuals_cannot_supply_a_later_operand(self):
        s = self.series([(1, None), (None, 3), (2, 3), (3, None), (1, None), (1, 5), (10, None)])
        self.assertEqual([v.observation.status for v in s], [
            "unseen_first_pair", "unseen_first_pair", "decoded", "negative_residual",
            "unseen_first_pair", "decoded", "point_range"])
        t = Totals.from_entries(s)
        self.assertEqual((t.changes, t.invalid, t.baselines), (0, 5, 2))


class Rewards(unittest.TestCase):
    @staticmethod
    def _payload():
        return {**dict.fromkeys(range(1, 10), 0), 6: 1, 10: "Kill", 12: 1, 13: 0, 14: 1}

    @staticmethod
    def _slots(before, after, size, player=6):
        fold = Fold()
        fold.apply(Position(1, 200, 10, 4), Binding(6, 0, 6), 3, before)
        fold.apply(Position(2, 200, 10, 4), Binding(player, 0, player), size, after)
        return rewards.History(tuple(fold.edits), tuple(fold.retirements), (), 2, 0, 0, ())

    def test_slot_repeat_preserves_both_pulses_and_checks_later_edits(self):
        value = self._payload()
        h = self._slots({2: value}, {0: value, 2: {10: "Death", 14: 2}}, 3)
        (edit, prior), = h.slot_repeats()
        self.assertEqual((edit.slot, prior.slot, prior.first_row), (0, 2, 1))
        self.assertEqual(prior.at, h.edits[0].at)
        self.assertEqual(len(list(h.pulses())), 2)
        self.assertEqual(len(list(h.life(4, 2, 1))), 1)
        self.assertEqual(len(list(self._slots({2: value}, {1: value}, 2).slot_repeats())), 1)

    def test_slot_repeat_requires_unique_payload_before_and_after(self):
        value = self._payload()
        for h in (self._slots({2: value}, {0: value}, 3),
                  self._slots({1: value, 2: value}, {0: value}, 1),
                  self._slots({2: value}, {0: value, 1: value}, 2),
                  self._slots({2: value}, {0: value}, 1, 10)):
            self.assertFalse(list(h.slot_repeats()))

    def test_slot_repeat_requires_all_words_and_metadata(self):
        value = self._payload()
        for current in ({k: v for k, v in value.items() if k != 2}, value | {9: 4},
                        value | {12: 2}, value | {13: 1}):
            self.assertFalse(list(self._slots({2: value}, {0: current}, 1).slot_repeats()))

    def test_sparse_presence_rename_and_shrink(self):
        fold = Fold()
        first = reward(fold, 20, {1: 0, 6: 4, 10: "Kill", 12: 0, 13: 0, 14: 1})
        self.assertEqual((first.amount, first.role, first.words[0], first.words[1]), (4, "K", 0, None))
        self.assertTrue(first.transmitted(0))
        with self.assertRaises(IndexError):
            first.transmitted(-1)
        rename = reward(fold, 21, {10: "Death", 14: 2})
        self.assertEqual((rename.role, rename.first_row, rename.words[5], rename.amount), ("D", 21, 4, None))
        self.assertEqual(reward(fold, 22, {6: 6}).amount, 2)
        self.assertIsNone(reward(fold, 23, {6: 0}).amount)
        self.assertEqual(reward(fold, 24, {6: 1, 10: "Kill", 14: 1}).amount, 1)
        fold.apply(Position(25, 201, 25, 4), Binding(6, 1, 6), 1, {})
        new = reward(fold, 26, {6: 1})
        self.assertEqual((new.first_row, new.role, new.amount, new.strategy), (26, None, 1, None))
        self.assertEqual([r.reason for r in fold.retirements], ["renamed", "renamed", "truncated"])

    def test_omitted_word_cannot_be_an_award_or_an_assumed_prior(self):
        fold = Fold()
        reward(fold, 1, {10: "Kill", 13: 1, 14: 0})
        later = reward(fold, 2, {6: 2, 12: 3})
        self.assertIsNone(later.role)
        self.assertIsNone(later.amount)
        self.assertIsNone(reward(fold, 3, {12: 4}).amount)
        self.assertEqual(reward(fold, 4, {6: 3}).amount, 1)

    def test_binding_requires_one_strictly_prior_info_and_no_conflicting_owner(self):
        roster = SimpleNamespace(actors=SimpleNamespace(at=lambda *_: True), states={6, 8})
        reader = Reader(roster)
        at = Position(50, 100, 12, 4)
        reader.players[6] = at, 4
        self.assertIsNone(reader.binding(at, {}).player)
        reader.players[6] = Position(49, 100, 12, 6), 4
        self.assertEqual(reader.binding(at, {}).player, 6)
        reader.owners = {x: (Position(1, 1, 1, x), 20) for x in (4, 8)}
        self.assertFalse(reader.binding(at, {}).agreement)
        self.assertIsNone(reader.binding(at, {}).player)
        reader.players[8] = Position(40, 50, 5, 8), 4
        self.assertIsNone(reader.binding(at, {}).direct)

    def test_loss_team_clear_is_independent_from_count(self):
        group = orbs.GAME[0]
        roster = SimpleNamespace(build="++Ares-Core+release-13.11", registry={28: ("RedTeam", 4)},
                                 actors=SimpleNamespace(on_channel=lambda row: {"class_path": group}),
                                 declared={group: {137: (STREAK, 1863385026), 138: (TEAM, 22256526)}})
        reader = Reader(roster)

        def send(i, key, value):
            slot = 137 if key == STREAK else 138
            packet = 1 if i < 2 else i
            row = dict(time_ms=packet, packet_id=packet, channel_index=5, actor_net_guid=4, object_net_guid=None,
                       group_path=group, field_name=key, handle=slot, compatible_checksum=roster.declared[group][slot][1],
                       value_i64=value, value_bool=None, value_f64=None, value_str=None,
                       bit_count=32 if slot == 137 else 8,
                       raw_bits=value.to_bytes(4, 'little') if slot == 137 else bytes([value << 1]))
            reader._streak(Position.at(i, row), row, key)
        send(0, STREAK, 2)
        send(1, TEAM, 28)
        send(2, TEAM, 0)
        send(3, STREAK, 0)
        first, clear, count = reader.streaks
        self.assertEqual((first.color, first.team_present, first.streak_present), ("Red", True, True))
        self.assertEqual((clear.team, clear.streak, clear.streak_present), (0, 2, False))
        self.assertEqual((count.team_row, count.streak, count.team_present), (2, 0, False))
        self.assertEqual(list(History.streaks_for(reader, 4)), [first, clear, count])
        self.assertEqual(list(History.streaks_for(reader, 0)), [])
        self.assertEqual(list(History.streak_writes(reader)), [first, count])
        view = reader.finish()
        self.assertEqual(list(view.for_game(4)), [first, clear, count])
        self.assertEqual(list(view.counts()), [first, count])
        self.assertEqual(list(view.recipients()), [first, clear])
        with self.assertRaisesRegex(WireError, "loss_order"):
            send(2, TEAM, 0)
        self.assertEqual(list(History.recipient_writes(reader)), [first, clear])
        with self.assertRaises(WireError):
            send(3, STREAK, 9)


class Orbs(unittest.TestCase):
    def setUp(self):
        self.a = orbs.Call(1, 200, 3, 2, 10, 8, 6, 12, 17)
        self.b = replace(self.a, first_row=3, packet_id=4)
        self.h = orbs.Hold(12, 17, 8, 6, 14, 16, 1, 2, 50, 200, 1, "closed", True, 3, .9, 1)
        self.close = {12: dict(time_ms=200, packet_id=5, physical_row_ordinal=6)}

    def receipts(self, calls=None, holds=None):
        return list(orbs.collect(calls or [self.a, self.b], holds or [self.h], self.close))

    def test_twin_requires_complete_matching_coordinates(self):
        self.assertEqual(len(self.receipts()), 1)
        for key in ("first_row", "time_ms", "packet_id", "actor", "channel", "body", "player", "orb", "opening"):
            with self.subTest(key=key):
                self.assertFalse(self.receipts([self.a, replace(self.b, **{key: getattr(self.b, key) + 1})]))
        self.assertFalse(self.receipts([self.a]))
        self.assertFalse(self.receipts([self.a, self.b, self.b]))

    def test_completion_gate_never_promotes_interruption(self):
        for patch in (dict(reciprocal=False), dict(body=10), dict(positive_samples=0),
                      dict(status="open_at_end"), dict(finish=2), dict(end_ms=201), dict(opening=1)):
            with self.subTest(patch=patch):
                self.assertFalse(self.receipts(holds=[replace(self.h, **patch)]))
        self.assertFalse(self.receipts(holds=[self.h, self.h]))
        self.close[12]["time_ms"] += 1
        self.assertFalse(self.receipts())

    def test_delayed_authority_requires_one_adjacent_progress_packet(self):
        sample = dict(time_ms=108, packet_id=8, row=24, value=.007813)
        proof = dict(time_ms=108, packet_id=8, row=26, user_net_guid=4)

        def confirm(auth, values):
            return orbs._confirmation(auth, values, 4, 100, 100)

        self.assertEqual(confirm([proof], [sample]), proof)
        for patch in (dict(packet_id=9), dict(user_net_guid=6), dict(row=27), dict(time_ms=109)):
            self.assertIsNone(confirm([dict(proof, **patch)], [sample]))
        self.assertIsNone(confirm([proof], [dict(sample, value=.1)]))
        self.assertIsNone(confirm([proof] * 2, [sample]))
        self.assertIsNone(confirm([dict(proof, time_ms=100, user_net_guid=2), proof], [sample]))

    def test_orb_counter_must_follow_both_calls(self):
        a = Action(6, "O", 200, None, 200, 37, 39)
        step = observation()
        self.assertEqual(gate(step, [a], [], []), ("O", "prior"))
        self.assertIsNone(gate(step, [replace(a, last_row=40)], [], [])[0])
        self.assertIsNone(gate(step, [a], [pulse(step)], [])[0])


class Accounting(unittest.TestCase):
    def test_death_action_retains_complete_damage_call_and_separate_kill_parent(self):
        hit = SimpleNamespace(event_ms=100, event_row=4, time_ms=120, checks=(), victim=8,
                              hit_row=10, character_row=28, last_hit_row=39, pawn=2,
                              verified_owner=6, kill_parent=53, kill_ms=120)
        combat = SimpleNamespace(deaths=[hit])
        death, kill = signals.combat_actions(combat)
        self.assertEqual((death.first_row, death.last_row, death.victim_pawn), (10, 39, 2))
        self.assertEqual((kill.first_row, kill.last_row), (53, 53))
        for character_row in (9, 40, None):
            hit.character_row = character_row
            self.assertFalse(list(signals.combat_actions(combat)))

    def test_game_rule_needs_the_exact_branch_channel_and_boolean(self):
        path = orbs.GAME[0]
        row = dict(actor_net_guid=2, time_ms=200, packet_id=30, channel_index=4, object_net_guid=None,
                   handle=77, group_path=path, field_name=signals.INFINITE, compatible_checksum=3590220532,
                   raw_bits=bytes([1]), bit_count=1, value_bool=None, value_str=None, value_i64=None,
                   value_f64=None)
        actors = SimpleNamespace(on_channel=lambda v: {"class_path": path} if v["channel_index"] == 4 else None)
        roster = SimpleNamespace(build=signals.INFINITE_BUILD, actors=actors,
                                 declared={path: {77: (signals.INFINITE, 3590220532)}})
        reader = SimpleNamespace(roster=roster, ability_rules=[])

        def send(r):
            signals.Reader._signal(reader, Position.at(38, r), r, path, signals.INFINITE)

        send(row)
        send(dict(row, raw_bits=bytes([0]), value_bool=False))
        self.assertEqual([r.enabled for r in reader.ability_rules], [True, False])
        for bad in (dict(row, channel_index=8), dict(row, value_bool=False), dict(row, bit_count=2),
                    dict(row, object_net_guid=8), dict(row, compatible_checksum=0)):
            with self.assertRaises(WireError):
                send(bad)
        roster.build = "++Ares-Core+release-13.02"
        with self.assertRaises(WireError):
            send(row)

    def test_game_rule_uses_all_three_prior_coordinates(self):
        step = SimpleNamespace(observation=observation())
        for ms, packet, i, expected in ((199, 29, 39, True), (200, 30, 39, True), (200, 30, 40, False),
                                         (201, 29, 39, False), (200, 31, 39, False)):
            rule = signals.AbilityRule(Position(i, ms, packet, 12), True)
            self.assertEqual(rule.before(step), expected)

    def test_respawn_and_reward_keep_their_own_proof(self):
        point = observation()
        life = Life(6, Position(34, 200, 28, 12), 35, 10, None)
        change = Marker(6, "respawn", Position(36, 200, 29, 10), 2, 1)
        step = SimpleNamespace(observation=point, conditional=point.conditional,
                               markers=[change], life=[life], pulses=[], possession=None)
        death = Action(6, "D", 75, 0, 80, 18, 18, victim_pawn=10)
        h = SimpleNamespace(steps=[step], life=[life], actions=[death])
        ev = History.respawn_evidence(h, 0)
        self.assertIs(ev.prior_death, death)
        self.assertIsNone(ev.death_reward)
        self.assertIsNone(ev.possession)
        edit = reward(Fold(), 44, {6: 1, 10: "Death", 12: 0, 13: 0, 14: 2})
        step.pulses.append(Pulse(edit, compare([point], 200, 1, 8)))
        self.assertIsNotNone(History.respawn_evidence(h, 0).death_reward)
        for entries in ([death, death], [replace(death, victim_pawn=12)]):
            h.actions = entries
            self.assertIsNone(History.respawn_evidence(h, 0).prior_death)
        h.actions = [death]
        h.life.append(Life(6, Position(20, 120, 21, 10), 21, 10, 8))
        self.assertIsNone(History.respawn_evidence(h, 0).prior_death)
        step.markers = [change._replace(previous=None)]
        self.assertIsNone(History.respawn_evidence(h, 0))
        self.assertIsNone(History.respawn_evidence(h, -1))

    def test_penalty_on_dynamic_percentage_component(self):
        for path in (signals.AFK, signals.AFK_PERCENTAGE):
            player, obj = 2, 6
            row = dict(actor_net_guid=player, time_ms=20, packet_id=3, channel_index=4, object_net_guid=obj,
                       handle=2, group_path=path, field_name=signals.PENALTY, compatible_checksum=3910849007,
                       raw_bits=bytes([1]), bit_count=1, value_bool=None, value_str=None, value_i64=None,
                       value_f64=None)
            roster = SimpleNamespace(build="++Ares-Core+release-13.11", actors=SimpleNamespace(on_channel=lambda _: True),
                                     states={player}, registry={}, declared={path: {2: (signals.PENALTY, 3910849007)}})
            reader = SimpleNamespace(roster=roster, markers=[])
            signals.Reader._signal(reader, Position.at(0, row), row, path, signals.PENALTY)
            self.assertEqual([(m.player, m.value) for m in reader.markers], [(player, True)])
            roster.registry[obj] = ("Other", 10)
            with self.assertRaises(WireError):
                signals.Reader._signal(reader, Position.at(1, row), row, path, signals.PENALTY)


    def test_cost_bands_and_unmeasured_modes(self):
        prefix = "++Ares-Core+release-"
        for stem, early, late, old, new in (("Breach", "11.07", "11.08", 9, 8),
                                            ("Vampire", "12.01", "12.02", 6, 7),
                                            ("Phoenix", "13.01", "13.02", 6, 7)):
            self.assertEqual(modeled_cost(prefix + early, orbs.GAME[0], stem), old)
            self.assertEqual(modeled_cost(prefix + late, orbs.GAME[1], stem), new)
        for mode in ("TDM", "Deathmatch", None):
            self.assertIsNone(modeled_cost(prefix + "13.11", mode, "Smonk"))
        self.assertEqual(modeled_cost(prefix + "china-13.11", orbs.GAME[0], "Smonk"), 8)
        self.assertIsNone(modeled_cost(prefix + "13.11", orbs.GAME[0], "Unknown"))
        self.assertIsNone(modeled_cost(prefix + "14.00", orbs.GAME[0], "Phoenix"))

    def test_competing_terminal_writes_do_not_strengthen_action_gate(self):
        from ultimate_evidence import _additional_pattern
        row = observation()
        witness = pulse(row)
        actions = [Action(6, "K", 180, 11, 200, 8, 9), Action(6, "P", 191, 12, 210, 12, 13)]
        self.assertEqual(_additional_pattern(row, 4, None, 8, [], [], actions, [witness]), "OverlapK")
        self.assertEqual(gate(row, actions, [witness], []), (None, None))
        actions[1] = replace(actions[1], witness_ms=200)
        self.assertIsNone(_additional_pattern(row, 4, None, 8, [], [], actions, [witness]))
        self.assertIsNone(_additional_pattern(row, 4, None, 8, [], [], [], []))
        self.assertEqual(_additional_pattern(row, 4, None, 4, [], [], [], []), "BalanceFill")

    def test_reset_detail_refines_only_other_and_preserves_the_base_pattern(self):
        step = Step(observation(), phase=3, round_number=2, cost=8, reset=None,
                    actions=(), pulses=(), markers=(), life=(), possession=None,
                    near_use_events=(), span_starts=(), casts=(), grant_pattern=None,
                    debit_pattern="Other", action_gate=None, statistic=None)
        self.assertEqual(step.debit_with_reset, "Other")
        detailed = replace(step, reset_span_start=0)
        self.assertEqual(detailed.debit_with_reset, "ResetThenBuy")
        self.assertEqual(detailed.debit_pattern, "Other")
        self.assertIsNone(replace(detailed, debit_pattern=None).debit_with_reset)

    def test_reset_end_requires_adjacent_exact_phase_clocks(self):
        from ultimate_evidence import _reset_span
        t = SimpleNamespace(transitions=[dict(time_ms=50, phase=2), dict(time_ms=200, phase=3)])
        spans = [dict(end_ms=50)]
        self.assertEqual(_reset_span(t, 200, spans), spans[0])
        self.assertIsNone(_reset_span(t, 201, spans))
        self.assertIsNone(_reset_span(t, 200, spans * 2))
        self.assertIsNone(_reset_span(t, 200, [dict(end_ms=51)]))

    def test_comparison_is_bounded_and_does_not_cherry_pick_later_amounts(self):
        rows = [observation(100), observation(210, 2), observation(700), observation(701)]
        result = compare(rows, 200, 1, 4)
        self.assertTrue(result.at_cap)
        self.assertEqual(len(result.candidates), 2)
        self.assertIsNone(result.first)
        self.assertEqual(compare(rows, 200, 2, 4).delay_ms, 10)
        self.assertEqual(compare(rows[2:], 200, 1, 4).delay_ms, 500)
        self.assertIsNone(compare(rows[3:], 200, 1, 4).first)
        self.assertIsNone(compare([observation(210, 1, 1)], 200, 1, 4).first)

    def test_double_kill_and_initial_statistic_are_independent_evidence(self):
        step = observation(delta=2)
        actions = [Action(6, "K", i, i, 200, 42, 42) for i in (150, 180)]
        stat = Marker(6, "K", Position(41, 200, 31, 6), 2)
        evidence = [pulse(step, 2)]
        self.assertEqual(gate(step, actions, evidence, [stat]), ("K", "initial_stat"))
        self.assertEqual(gate(step, actions, evidence, [stat._replace(previous=0)]), ("K", "prior"))
        self.assertIsNone(gate(step, actions, evidence * 2, [stat])[0])
        self.assertIsNone(gate(step, actions, evidence, [stat] * 2)[0])
        for change in (dict(time_ms=149), dict(witness_ms=201), dict(role="D")):
            self.assertIsNone(gate(step, [replace(actions[0], **change), actions[1]], evidence, [stat])[0])

    def test_objective_join_requires_uniqueness_on_both_sides(self):
        from unittest.mock import patch
        call = ("P", Position(1, 250, 1, 2), 3, 6, True)
        native = dict(group="spikePlanted", time1=200)
        with patch("ultimate_signals.balance.event_candidate", lambda row, group: row["group"] == group), \
                patch("ultimate_signals.balance.event_issue", return_value=None):
            self.assertTrue(list(objective_actions([native], [call]))[0].indirect)
            self.assertFalse(list(objective_actions([native] * 2, [call])))
            self.assertFalse(list(objective_actions([native], [call] * 2)))
            self.assertFalse(list(objective_actions([dict(native, time1=199)], [call])))

    def test_overtime_needs_a_transition_a_switch_and_an_independent_reward(self):
        starts = [dict(time_ms=i) for i in range(24)]
        transitions = [dict(time_ms=200, old_phase=5, phase=2, state_row_ordinal=41, round_event_ordinal=None)]
        switches = [(5, dict(time1=150, word0=23))]
        edit = reward(Fold(), 50, {10: "OvertimeStart", 13: 0, 14: 0})
        step = observation(delta=0, removed=10)

        def classify(events, edits):
            return _reset(orbs.GAME[0], step, transitions, events, starts, edits)

        self.assertIsNone(classify(switches, [edit]).next_start)
        self.assertIsNone(classify([(5, dict(time1=149, word0=23))], [edit]))
        self.assertIsNone(classify(switches * 2, [edit]))
        self.assertIsNone(classify(switches, []))
        transitions[0]["old_phase"] = 2
        self.assertIsNone(classify(switches, [edit]))

    def test_clove_requires_life_witnesses_and_swift_opening_has_precedence(self):
        at = Position(10, 200, 8, 4)
        possession = Return(6, at, at, 12)
        reset = Life(6, at, 11, 4, None)
        raise_ = Life(6, at, 14, 4, 22)
        markers = [Marker(6, "respawn", at, 4, 3)]
        args = (markers, possession, [reset, raise_], True, [])
        self.assertEqual(_grant(observation(), orbs.GAME[0], 4, None, None, *args), "ReturnLive")
        self.assertIsNone(_grant(observation(), orbs.GAME[0], 4, None, None, *args[:2], [reset], True, []))
        start = dict(round=4, time_ms=199)
        for amount in (2, 3):
            step = observation(delta=amount)._replace(held=amount)
            self.assertEqual(_grant(step, orbs.GAME[1], 3, start, None, *args), "Swift")
        self.assertIsNone(_grant(observation(delta=2), orbs.GAME[1], 3, start, None, *args))

    def test_gekkos_mixed_recast_preserves_both_amounts(self):
        step = observation(delta=-7, removed=8)
        markers = [Marker(6, TEMP, Position(40, 200, 4, 56), False)]
        self.assertEqual(step.conditional, Change(-7, 1, 8))
        self.assertEqual(_debit(step, 4, None, None, markers, [], [1], {1}, []), "Recast")
        self.assertEqual(_grant(step, orbs.GAME[0], 4, None, None, markers, None, [], False, []), "TempOff")


if __name__ == "__main__":
    unittest.main()


class StandaloneQueries(unittest.TestCase):
    def test_mask_includes_unreadable_names_on_the_measured_slots(self):
        state = rewards.PLAYER_STATE_GROUPS[0]
        game = orbs.GAME[0]
        batch = pa.RecordBatch.from_pydict({
            "group_path": [state, rewards.OEPI, game, game, orbs.wire.USABLE, orbs.wire.USER,
                           game + "_ClassNetCache", game],
            "field_name": pa.array([None] * 8, type=pa.string()),
            "handle": pa.array([29, 18, 137, 138, 4, 5, 9, 4], type=pa.uint32()),
        })
        mask = rewards._selection("++Ares-Core+release-13.11")
        self.assertEqual([i for i, x in enumerate(mask(batch).to_pylist()) if x], [0, 1, 2, 3])
        self.assertEqual([i for i, x in enumerate(orbs._selection()(batch).to_pylist()) if x], [4, 5, 6])

    def test_unreadable_known_slots_invalidate_their_prior_observations(self):
        roster = SimpleNamespace(build="++Ares-Core+release-13.11", actors=SimpleNamespace(on_channel=lambda _: None))
        reader = Reader(roster)
        value = reward(reader.fold, 1, {6: 1, 10: "Kill", 13: 0, 14: 1})
        reader.players[4] = value.at, 6
        reader.owners[4] = value.at, 8
        reader.latest[4] = 0
        slots = [(rewards.OEPI, 18), (rewards.PLAYER_STATE_GROUPS[0], 29),
                 (rewards.PLAYER_STATE_GROUPS[0], 11), (orbs.GAME[0], 138)]
        for i, (group, handle) in enumerate(slots, 2):
            reader.observe(i, dict(actor_net_guid=4, group_path=group, field_name=None,
                                   time_ms=200, packet_id=4, handle=handle))
        self.assertEqual(reader.fold.slots, {})
        self.assertEqual((reader.players, reader.owners, reader.latest), ({}, {}, {}))
        reader.children.append((10, {}))
        data = reader.finish()
        self.assertEqual(data.refused, (2, 3, 4, 5, 10))
        self.assertEqual(list(data.pulses()), [(value, 1)])
        self.assertEqual(list(data.life(4, 1, 1)), [value])
        self.assertFalse(list(data.life(4, 1, 2)))

    def test_broken_spawn_key_invalidates_the_body_in_both_readers(self):
        group = rewards.PLAYER_STATE_GROUPS[0]
        roster = SimpleNamespace(history={(4, orbs.wire.SPAWN): [(1, 20, 10, 8)]})
        row = dict(group_path=group, field_name=None, actor_net_guid=4, time_ms=22, packet_id=12, handle=30)
        self.assertTrue(orbs.balance._observe_body(roster, 3, row, 30))
        self.assertEqual(roster.history[4, orbs.wire.SPAWN][-1], (3, 22, 12, None))
        with self.assertRaisesRegex(WireError, "ultimate_body_order"):
            orbs.balance._observe_body(roster, 4, dict(row, packet_id=11), 30)

    def test_empty_standalone_queries_do_not_require_balance_or_damage(self):
        roster = SimpleNamespace(build="++Ares-Core+release-13.11", actors=SimpleNamespace(opens={}, closes={}),
                                 declared={}, registry={})
        with (patch.object(orbs.combat_stream, "roster", return_value=roster),
              patch.object(rewards, "iter_selected", return_value=()),
              patch.object(orbs, "iter_selected", return_value=())):
            self.assertFalse(orbs.build("empty").calls)
            self.assertFalse(rewards.build("empty").edits)
