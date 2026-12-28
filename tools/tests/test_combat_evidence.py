"""Adversarial joins for the opt-in combat and Spike queries."""
from collections import Counter
from dataclasses import replace
from types import SimpleNamespace
import unittest

import support  # noqa: F401
import combat_evidence as e
from combat_history import History
from combat_reports import Patch, Write
from extract_rounds import DefuseCall, SpikeBeep, SpikeClock, SpikeEvidence, SpikeWrite, _defuse_windows
import spike_calls as spike


def fatal():
    item = dict(Assister=6, AssistType=3, opposes_victim=True)
    params = dict(Character=10, DamageType=5, DamageTaken=7.5, RegionalDamage=1,
                  bDamageKilledTarget=True, DamagerPlayerState=2, EventInstigatorPawn=20,
                  AssistsList=[item])
    hit = dict(first_row_ordinal=5, last_row_ordinal=10, time_ms=200, packet_id=1,
               actor_net_guid=10, parameters=params, victim=dict(player_state_net_guid=4))
    members = dict(victim_ref=4, round_number=2, damage_type_ref=5, damage_taken=7.5,
                   damage_region=1, assisting_players=[dict(ref=6)])
    kill = dict(actor_net_guid=2, time_ms=200, packet_id=2, members=members, element_index=0,
                physical_parent_row_ordinal=11)
    link = dict(kill_data=[dict(parent_row_ordinal=11, element_index=0)], assists=[item],
                damager_player_state_net_guid=2, credit_player_state_net_guid=2, damager_opposes_victim=True)
    return hit, kill, link


class CombatEvidenceTests(unittest.TestCase):
    def test_type_amount_region_and_order_cannot_disambiguate(self):
        h, k, link = fatal()
        self.assertEqual(e._member_checks(h, k, link, 2, Counter({(11, 0): 1})), [])
        self.assertIn("ambiguous_claim", e._member_checks(h, k, link, 2, Counter({(11, 0): 2})))
        link["kill_data"].append(dict(parent_row_ordinal=13, element_index=0))
        self.assertIn("ambiguous_claim", e._member_checks(h, k, link, 2, Counter({(11, 0): 1})))

    def test_reversed_order_retains_multiset_identity(self):
        h, k, link = fatal()
        link["assists"].append(dict(Assister=8))
        k["members"]["assisting_players"].insert(0, {"ref": 8})
        self.assertEqual(e._member_checks(h, k, link, 2, Counter({(11, 0): 1})), ["assister_order"])
        k["members"]["assisting_players"][1]["ref"] = 8
        self.assertEqual(e._member_checks(h, k, link, 2, Counter({(11, 0): 1})), ["assister_membership"])

    def test_same_packet_and_prior_coordinates_are_not_confirmations(self):
        h, k, link = fatal()
        for changes in ({"packet_id": 1}, {"time_ms": 2200}, {"physical_parent_row_ordinal": 10}):
            self.assertIn("coordinates", e._member_checks(h, dict(k, **changes), link, 2, Counter({(11, 0): 1})))
        h["parameters"]["KillCreditPlayerState"] = 0
        self.assertIn("coordinates", e._member_checks(h, k, link, 2, Counter({(11, 0): 1})))

    def test_measured_fall_causers_need_the_entire_package_chain(self):
        reg = {5: ("DmgType_FallDamage_C", 7), 7: ("/Game/DamageTypesShared/DmgType_FallDamage", None),
               9: ("BP_PlayerKillVolume_InfinityFallDamage_2", 11), 11: ("PersistentLevel", 13),
               13: ("Map", 15), 15: ("/Game/Maps/Map", None)}
        p = dict(DamageType=5, DamageCauser=9)
        self.assertEqual(e._cause(reg, p), "fall_volume")
        self.assertEqual(e._cause(reg, dict(p, DamageCauser=0)), "fall_null")
        del reg[15]
        self.assertEqual(e._cause(reg, p), "fall_other")
        del reg[7]
        self.assertEqual(e._cause(reg, p), "other")

    def test_assist_code_disagreement_is_one_credit(self):
        h, _, link = fatal()
        reader = SimpleNamespace(hits=[h], by_hit={5: link}, transitions=[], pairs=e._Reports())
        claims = e._Claims(reader, [(100, 2)])
        key = 6, 4, 2, 2
        reader.pairs.tuples[key].append((12, 200, 2, (), 4))
        a = claims.assistant(h, link, 2, link["assists"][0], 2)
        self.assertTrue(a.opposed_credit)
        self.assertEqual((a.report_status, a.rpc_type, a.report_type, a.consensus_type),
                         ("conflict", 3, 4, None))
        reader.pairs.tuples[key].append((14, 200, 2, (), 3))
        self.assertEqual(claims.assistant(h, link, 2, link["assists"][0], 2).report_status, "ambiguous")

    def test_reuse_intervening_life_and_wrong_slot_reject_delayed_tuple(self):
        h, _, link = fatal()
        reader = SimpleNamespace(hits=[h], by_hit={5: link}, transitions=[], pairs=e._Reports())
        claims = e._Claims(reader, [(100, 2)])
        key = 6, 4, 2, 2
        reader.pairs.tuples[key].append((12, 738, 2, (1,), 3))
        reader.pairs.changes[key[:3]].append((3, (1,)))
        reader.pairs.parents[6].extend((3, 12))

        def query():
            return claims.assistant(h, link, 2, link["assists"][0], 2)

        self.assertEqual((query().report_status, query().delayed_ms, query().consensus_type),
                         ("missing", 538, None))
        reader.transitions.append((11, 6))
        self.assertIsNone(query().delayed_ms)
        reader.transitions.clear()
        claims.by_round[key] = 2
        self.assertIsNone(query().delayed_ms)
        claims.by_round[key] = 1
        reader.pairs.changes[key[:3]][0] = (3, (2,))
        self.assertIsNone(query().delayed_ms)

    def test_sparse_round_replacement_clears_a_previous_kill(self):
        for key in (3, 5):
            for history in (History(), e._RoundHistory()):
                row = {"actor_net_guid": 2, "object_net_guid": 8}
                history.apply(row, Patch(3, {2: {key: Write(4, 2), 22: Write(5, True)}}))
                history.apply(row, Patch(3, {2: {key: Write(13, 4)}}))
                self.assertEqual(22 in history.reports[2, 8][2], type(history) is History)

    def test_only_strictly_earlier_unique_round(self):
        self.assertIsNone(e._number([(101, 0)], 101))
        self.assertIsNone(e._number([(101, 0), (101, 1)], 102))
        self.assertEqual(e._number([(101, 0), (121, 1)], 120), 0)


class AssistMarkerTests(unittest.TestCase):
    def test_damage_type_and_equipment_fields_survive_a_missing_report(self):
        h, _, link = fatal()
        earlier = dict(h, first_row_ordinal=1, last_row_ordinal=4, time_ms=100,
                       parameters=dict(h["parameters"], bDamageKilledTarget=False,
                                       DamageDealt=8., DamageTaken=5., DamagerPlayerState=6))
        item, = link["assists"]
        item.update(AssistTag=65535, AssistingEquippable=24, prior_damage_row_ordinals=[1, 5])
        reader = SimpleNamespace(hits=[earlier, h], by_hit={5: link}, transitions=[], pairs=e._Reports())
        a = e._Claims(reader, [(100, 2)]).assistant(h, link, 2, item, 2)
        self.assertEqual((a.rpc_tag_index, a.rpc_tag, a.instance, a.equipment_class), (65535, None, 24, None))
        self.assertTrue(a.has_positive_damage)
        self.assertEqual(a.prior_hits, (e.PriorDamage(1, 8., 5.),))
        self.assertFalse(replace(a, prior_hits=(e.PriorDamage(1, 8., 0.), e.PriorDamage(2, 0., 5.))).has_positive_damage)
        self.assertEqual(a.report_status, "missing")

    def test_instance_or_exact_static_class_and_package_are_needed(self):
        actor = e.Associated(20, 7, "/Game/Example.Example_C")
        a = e.Assist(6, 3, None, True, "missing")
        self.assertIsNone(actor.agrees(a))
        self.assertIsNone(actor.agrees(replace(a, instance=0)))
        self.assertTrue(actor.agrees(replace(a, instance=20)))
        self.assertFalse(actor.agrees(replace(a, instance=22)))
        static = replace(a, equipment_class=3, equipment_path="Example_C")
        self.assertIsNone(actor.agrees(static))
        self.assertFalse(actor.agrees(replace(static, equipment_package="/Game/Other")))
        self.assertTrue(actor.agrees(replace(static, equipment_package="/Game/Example")))

    @staticmethod
    def witnesses():
        a = e.Assist(6, 2, None, False, "missing", instance=20)
        hit = SimpleNamespace(dealer=2, time_ms=100, packet_id=10, hit_row=50, assists=(a,))
        source = dict(player_state_net_guid=6, character_net_guid=12, player_state_row_ordinal=3,
                      spawned_row_ordinal=4)
        target = dict(source, player_state_net_guid=2, character_net_guid=10)
        actors = SimpleNamespace(at=lambda *args: {"class_path": "/Game/Example.Example_C",
                                                   "physical_row_ordinal": 7})
        r = SimpleNamespace(current_body=lambda *args: target, actors=actors, registry={},
                            body=lambda pawn, *args: {10: target, 12: source}.get(pawn))
        changes, lives = [], []
        for i, (label, package) in enumerate(e._MARKERS):
            guid = 11 + 4 * i
            r.registry[guid], r.registry[guid+2] = (label, guid+2), (package, None)
            lives.append(SimpleNamespace(definition=guid, definition_path=label))
            changes.append(SimpleNamespace(lifetime=i, source=12, associated=22-2*i,
                                           at=e.Position(10+i, 80, 4, 2, 10, 4)))
        effects = SimpleNamespace(lifetimes=lives, latest_before=lambda *_: enumerate(changes))
        return hit, r, effects, changes

    def test_multiple_markers_never_cast_a_vote_or_create_an_award(self):
        h, r, effects, _ = self.witnesses()
        markers = e.Markers(tuple(e._markers([h], effects, r)))
        self.assertEqual([x.kind for x in markers.for_player(6)], ["heal", "resurrection"])
        self.assertEqual([x.equipment_agrees for x in markers.for_assist(0, 0)], [False, True])
        self.assertFalse(list(markers.for_assist(1, 0)))
        self.assertFalse(list(markers.for_player(2)))
        self.assertFalse(h.assists[0].opposed_credit)
        self.assertIsNone(h.assists[0].consensus_type)

    def test_conflicting_definition_newer_clock_wrong_body_and_changed_ownership(self):
        for i in range(7):
            h, r, effects, changes = self.witnesses()
            changes.pop()
            if i == 0:
                r.registry[13] = ("/Game/Other", None)
            elif i == 1:
                r.registry[13] = (r.registry[13][0], 15)
            elif i == 2:
                changes[0].at = changes[0].at._replace(time_ms=101)
            elif i == 3:
                changes[0].at = changes[0].at._replace(packet_id=11)
            elif i == 4:
                changes[0].source = 10
            elif i == 5:
                target = r.current_body()
                r.current_body = lambda *_: dict(target, spawned_row_ordinal=9)
            else:
                changes[0].source = None
            self.assertFalse(list(e._markers([h], effects, r)))


class SignalTests(unittest.TestCase):
    def setUp(self):
        h, _, link = fatal()
        h["victim"].update(character_net_guid=10, player_state_row_ordinal=1, spawned_row_ordinal=2)
        h["packet_id"] = 4
        self.hit = h
        victim = e.Body.read(h["victim"])
        self.proof = e.Source(20, "body", e.Body(20, 2, 1, 2))
        self.alarm = e.Spotting(3, 4, 200, 3, 10, None, victim)
        self.call = e.Notification(3, 4, 200, 3, 10, victim, None, self.proof)
        self.reader = SimpleNamespace(hits=[h], by_hit={5: link}, alarms=[self.alarm],
                                      notifications=[self.call], source=lambda hit, pawn: self.proof,
                                      callers={(200, 10): [0]}, calls={(200, 10): [0]})

    def links(self):
        return e._Claims(self.reader, [(100, 2)]).signals(self.hit, 2)

    def test_alarm_omission_and_later_independent_lethal(self):
        self.assertEqual(self.links(), (0, 0))
        for changes in (dict(first_row=5, last_row=5), dict(packet_id=4), dict(time_ms=199),
                        dict(caller_body=None), dict(caller_body=replace(self.alarm.caller_body, spawn_row=3)),
                        dict(sightings=()), dict(sightings=((30, (1., 2., 3.)),) * 6)):
            self.reader.alarms[0] = replace(self.alarm, **changes)
            self.assertEqual(self.links(), (None, 0))

    def test_uniqueness_precedes_signal_verification(self):
        self.reader.callers[200, 10].append(0)
        self.assertEqual(self.links(), (None, 0))
        self.reader.callers[200, 10].pop()
        self.reader.calls[200, 10].append(0)
        self.assertEqual(self.links(), (0, None))
        self.reader.calls[200, 10].pop()
        self.reader.hits.append(self.hit)
        self.assertEqual(self.links(), (None, None))

    def test_notification_source_has_to_survive_until_damage(self):
        for changes in (dict(packet_id=4), dict(last_row=5), dict(victim_body=None),
                        dict(source=replace(self.proof, body=replace(self.proof.body, state_row=3)))):
            self.reader.notifications[0] = replace(self.call, **changes)
            self.assertEqual(self.links(), (0, None))
        self.reader.notifications[0] = self.call
        self.proof = replace(self.proof, kind="controlled", possession=e.Possession(1, 2, 3, 6, 4, 5, 6))
        self.assertEqual(self.links(), (0, None))


class DefuseTests(unittest.TestCase):
    @staticmethod
    def write(row, field, value, opening=1):
        return SpikeWrite(row, 200, 10, 8, opening, field, value)

    def test_identity_boundary_censoring_and_orphan_completion(self):
        rows = [self.write(1, spike.DEFUSER, 6), self.write(2, spike.STATE, 1),
                self.write(3, spike.STATE, 2, 5)]
        first, second = _defuse_windows(rows, [])
        self.assertEqual((first.outcome, first.character), ("censored", 6))
        self.assertEqual((second.outcome, second.start, second.character), ("completed", None, None))

    def test_competing_and_shifted_calls_do_not_override_flags(self):
        rows = [self.write(1, spike.STATE, 1), self.write(2, spike.DEFUSER, 4),
                self.write(3, spike.STATE, 2), self.write(4, spike.FLAG, True)]
        call = DefuseCall(1, 1, 200, 10, spike.DONE, 4, None)
        self.assertEqual(next(_defuse_windows(rows, [call])).completion_call, call)
        for candidates in ([call, call], [call._replace(time_ms=2200)], [call._replace(character=2)]):
            window, = _defuse_windows(rows, candidates)
            self.assertIsNone(window.completion_call)
            self.assertEqual(window.completion_flag, rows[-1])

    def test_flag_is_independent_of_state_and_member_changes(self):
        self.assertFalse(list(_defuse_windows([self.write(1, spike.FLAG, True)], [])))
        rows = [self.write(1, spike.STATE, 1), self.write(2, spike.DEFUSER, 8),
                self.write(3, spike.DEFUSER, 4), self.write(4, spike.STATE, 2)]
        window, = _defuse_windows(rows, [DefuseCall(1, 1, 200, 10, spike.DONE, 8, None)])
        self.assertTrue(window.conflict)
        self.assertIsNone(window.completion_call)

    def test_late_defuser_is_scoped_to_completion_and_consumed(self):
        rows = [self.write(0, spike.STATE, 2), self.write(1, spike.DEFUSER, 12),
                self.write(2, spike.STATE, 1), self.write(3, spike.DEFUSER, 20),
                self.write(4, spike.STATE, 1)]
        self.assertEqual([w.character for w in _defuse_windows(rows, [])], [12, 20, None])
        for late in (rows[1]._replace(time_ms=201), rows[1]._replace(packet_id=11)):
            self.assertIsNone(next(_defuse_windows([rows[0], late], [])).character)

    def test_flag_and_state_require_unique_reciprocal_confirmation(self):
        rows = [self.write(1, spike.STATE, 2), self.write(2, spike.DEFUSER, 12),
                self.write(3, spike.FLAG, True)]
        calls = (DefuseCall(4, 4, 200, 10, spike.DONE, 12, None),)

        def confirmed():
            data = SpikeEvidence(tuple(rows), calls, tuple(_defuse_windows(rows, calls)), (), ())
            return list(data.confirmed_completions())

        self.assertEqual(len(confirmed()), 1)
        rows[-1] = self.write(3, spike.FLAG, False)
        self.assertFalse(confirmed())
        rows[-1] = self.write(3, spike.FLAG, True)
        rows.append(self.write(4, spike.STATE, 2))
        self.assertTrue(all(w.completion_flag is None for w in _defuse_windows(rows, calls)))
        self.assertFalse(confirmed())

    def test_bounded_windows_and_bomb_generation(self):
        rows = (self.write(0, spike.DEFUSER, 12), self.write(1, spike.DEFUSER, 0),
                self.write(2, spike.STATE, 1), self.write(3, spike.STATE, 1, 2),
                self.write(4, spike.STATE, 0))
        data = SpikeEvidence(rows, (), tuple(_defuse_windows(rows, [])), (), ())
        self.assertIsNone(data.defusing_at(8, 1, 1))
        self.assertIsNone(data.defusing_at(8, 1, 2).character)
        self.assertIsNotNone(data.defusing_at(8, 1, 3))
        self.assertIsNone(data.defusing_at(8, 1, 4))
        self.assertIsNone(data.defusing_at(8, 2, 3))

    def test_typed_beep_exposes_both_clocks_and_distinguishes_omitted_from_zero(self):
        prior = SpikeClock(1, 90, 1, 8, 1, 21.0)
        after = SpikeClock(3, 110, 3, 8, 1, 19.0)
        tick = SpikeBeep(2, 100, 2, 8, 1, None, None, prior, after)
        data = SpikeEvidence((), (), (), (), (), (prior, after), (tick,))
        self.assertEqual(list(data.clocks_for(8, 1)), [prior, after])
        self.assertEqual(list(data.beeps_for(8, 1)), [tick])
        self.assertEqual(list(data.beeps_for(8, 2)), [])
        self.assertEqual(tick.nearest(), prior)
        self.assertIs(tick.band_agrees(), True)
        self.assertIs(tick._replace(state_code=1).band_agrees(), False)
        for code in (0, 5, 7):
            self.assertIsNone(tick._replace(state_code=code).band_agrees())
        self.assertIsNone(tick._replace(prior_clock=None).band_agrees())
