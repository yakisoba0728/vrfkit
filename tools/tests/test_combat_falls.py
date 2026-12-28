"""Fall reports compare independently with a complete call and a prior life."""
from dataclasses import replace
from types import SimpleNamespace
import unittest

import support  # noqa: F401
import combat_evidence as combat
import combat_falls as falls


def call(row, time, player=2):
    p = dict(DamagerPlayerState=player, VictimRespawnNumber=1, DamageTaken=30., DamageDealt=33., DamageCauser=0)
    return dict(first_row_ordinal=row, last_row_ordinal=row + 29, time_ms=time, packet_id=time,
                actor_net_guid=210, channel_index=1, object_net_guid=None, parameters=p,
                victim=dict(player_state_net_guid=10))


def lethal(**options):
    return SimpleNamespace(**(dict(hit_row=500, time_ms=100, packet_id=100, victim=10, pawn=210,
                                   round_number=2, cause="fall_null") | options))


def pair():
    rows = tuple(dict(side=side, hit_change=1, damage_change=33., kill_change=False)
                 for side in ("received", "dealt"))
    return combat.Interaction(600, 100, 101, 10, 10, 2, (40, 42, 1, 2, 0, 560), None, None, None, rows)


def inspect_fall(prior=(), pairs=(), death=None):
    hit = call(500, 100)
    by_row = {h["first_row_ordinal"]: h for h in (*prior, hit)}
    deaths = (lethal(cause="other"), death or lethal())
    rows = tuple(falls.collect(deaths, by_row, pairs, [(10, 2)]))
    return combat.Evidence("observed", deaths, (), {}, pairs, falls=rows)


class FallEvidenceTests(unittest.TestCase):
    def test_independent_rpc_amounts_and_regional_flags(self):
        r = pair()
        h = inspect_fall(pairs=(r,))
        self.assertIsNone(h.fall_evidence(0))
        self.assertIsNone(h.fall_evidence(-1))
        f = h.fall_evidence(1)
        self.assertTrue(f.base)
        self.assertEqual(f.causer, 0)
        self.assertEqual((f.first.row, f.last.row), (500, 529))
        v = f.regional_amounts()
        self.assertTrue(v.both_equal(f.dealt))
        self.assertFalse(v.both_equal(f.taken))
        self.assertFalse(v.dealt_kill or v.received_kill)
        r.regions[0]["kill_change"] = True
        self.assertTrue(f.regional_amounts().received_kill)
        self.assertFalse(f.regional_amounts().dealt_kill)

    def test_ambiguity_before_comparing_amounts_and_flags(self):
        r = pair()
        a, b = r.regions
        for candidates in ((), (r, r), (replace(r, packet_id=100),), (replace(r, parent_row=529),),
                           (replace(r, regions=(a, b, dict(a, hit_change=None))),),
                           (replace(r, regions=(a, a)),), (replace(r, regions=(a,)),),
                           (replace(r, regions=(a, dict(b, hit_change=2))),),
                           (replace(r, regions=(a, dict(b, damage_change=float("nan")))),)):
            self.assertIsNone(inspect_fall(pairs=candidates).fall_evidence(1).regional_amounts())

    def test_wrong_round_participant_time_and_reporter_never_form_a_self_pair(self):
        r = pair()
        candidates = tuple(replace(r, **args) for args in (dict(reporter=12), dict(participant=12),
                                                            dict(time_ms=101), dict(round_number=3)))
        h = inspect_fall(pairs=candidates)
        self.assertFalse(h.fall_evidence(1).reports)
        h = inspect_fall((call(80, 20),), (r,), lethal(round_number=None))
        self.assertFalse(h.fall_evidence(1).latest)
        self.assertFalse(h.fall_evidence(1).reports)

    def test_keep_all_tied_hits_without_selecting_the_credited_dealer(self):
        hits = [call(15, 20, 8), call(80, 40, 4), call(120, 40, 4), call(160, 40, 2)]
        f = inspect_fall(hits[:-1]).fall_evidence(1)
        self.assertEqual([v.first.row for v in f.latest], [80, 120])
        self.assertEqual(f.latest_player, 4)
        f = inspect_fall(hits).fall_evidence(1)
        self.assertIsNone(f.latest_player)
        self.assertEqual([v.last.row for v in f.latest], [109, 149, 189])

    def test_earlier_damage_requires_exact_victim_life_and_field_order(self):
        h = call(100, 50)
        invalid = (dict(victim=None), dict(victim=dict(player_state_net_guid=12)), dict(actor_net_guid=214),
                   dict(last_row_ordinal=500), dict(time_ms=10), dict(time_ms=100), dict(packet_id=100))
        params = (dict(VictimRespawnNumber=2), dict(DamageDealt=0), dict(DamageTaken=0),
                  dict(DamagerPlayerState=10), dict(DamagerPlayerState=0), dict(DamagerPlayerState=3))
        for bad in [*(h | v for v in invalid), *(dict(h, parameters=h["parameters"] | p) for p in params)]:
            self.assertFalse(inspect_fall((bad,)).fall_evidence(1).latest)
