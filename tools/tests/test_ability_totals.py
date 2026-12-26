"""Binary32 prefix comparisons, including failed controls and incomplete updates."""
from __future__ import annotations

import math
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from ability_totals import Contribution, Prefix
from wire_bits import WireError


def hit(i=10, amount=1., ms=100, packet=2):
    return Contribution(i, i + 3, ms, packet, amount)


def mark(value, *, at=100, ms=250, previous=None, cast=0, start=100, packet=9, ambiguous=False):
    return dict(cast_index=cast, first_seen_ms=start, value_row_ordinal=at, packet_id=packet,
                time_ms=ms, previous_value=previous, value=value, ambiguous=ambiguous)


class PrefixTests(unittest.TestCase):
    def test_wait_for_the_counter_without_taking_unreported_later_calls(self):
        calls = [hit(), hit(15, 2., 120), hit(20, 4., 200), hit(30, 1., 330, 10)]
        p = Prefix(calls)
        first = p.compare(mark(3.))
        self.assertEqual("unique_sum", first["result"])
        self.assertEqual(2, first["calls"])
        self.assertEqual((10, 15), (first["first_call_ordinal"], first["last_call_ordinal"]))
        self.assertEqual(130, first["lag_ms"])
        self.assertEqual(0, first["first_minus_observation_ms"])
        self.assertTrue(first["from_zero"])
        self.assertEqual((1., 7., 7., 3., 8.),
                         tuple(first[k] for k in ("one_fewer", "one_more", "all_preceding", "minus_100_ms", "plus_100_ms")))
        self.assertEqual(p.consumed, 2)
        next_update = p.compare(mark(7., at=120, previous=3.))
        self.assertEqual((1, 20, False), (next_update["calls"], next_update["last_call_ordinal"], next_update["from_zero"]))
        self.assertEqual(100, next_update["first_minus_observation_ms"])
        self.assertEqual(3, p.consumed)
        switched = p.compare(mark(1., at=130, start=330, ms=350, packet=12, cast=1))
        self.assertEqual((1, 30), (switched["calls"], switched["first_call_ordinal"]))
        self.assertIsNone(switched["one_more"])
        self.assertEqual(4, p.consumed)

    def test_prior_binary32_addition_is_not_a_sum_rounded_once(self):
        p = Prefix([hit(1, 16777216.), hit(6), hit(10), hit(19, 4.)])
        proof = p.compare(mark(16777220.))
        self.assertEqual("unique_sum", proof["result"])
        self.assertEqual(16777216., proof["one_fewer"])
        self.assertNotEqual(16777220., 16777216. + 1. + 1. + 4.)
        self.assertEqual(4, p.consumed)

    def test_rounded_equal_endpoints_must_not_break_a_tie(self):
        p = Prefix([hit(1, 16777216.), hit(10), hit(20)])
        proof = p.compare(mark(16777216.))
        self.assertEqual(3, proof["equal_prefixes"])
        self.assertEqual("ambiguous_sum", proof["result"])
        self.assertEqual(0, p.consumed)
        self.assertIsNone(proof["last_call_ordinal"])

    def test_only_completed_calls_can_match_at_an_equal_tick(self):
        for changes in (dict(at=13), dict(packet=1), dict(ms=99)):
            p = Prefix([hit()])
            self.assertNotEqual(p.compare(mark(1., **changes))["result"], "unique_sum")
            self.assertEqual(p.consumed, 0)
        p = Prefix([hit()])
        self.assertEqual(p.compare(mark(1., at=14, packet=2, ms=100))["lag_ms"], 0)

    def test_first_observation_can_follow_healing(self):
        p = Prefix([hit(), hit(20, 2., 150)])
        earlier = p.compare(mark(1., start=110))
        self.assertEqual(("unique_sum", -10), (earlier["result"], earlier["first_minus_observation_ms"]))
        next_cast = p.compare(mark(2., at=120, start=150, cast=2))
        self.assertEqual(("unique_sum", 0), (next_cast["result"], next_cast["first_minus_observation_ms"]))
        self.assertEqual(2, p.consumed)

    def test_cast_observation_never_discards_earlier_calls_to_force_a_match(self):
        p = Prefix([hit(), hit(20, 2., 150)])
        bad = p.compare(mark(2., start=125))
        self.assertEqual("no_equal_sum", bad["result"])
        self.assertIsNone(bad["first_minus_observation_ms"])
        self.assertEqual("prior_unresolved", p.compare(mark(3., at=120, start=150))["result"])
        self.assertEqual(0, p.consumed)

    def test_future_call_counts_only_in_the_control(self):
        for later, shifted in ((300, 3.), (500, 1.)):
            p = Prefix([hit(), hit(110, 2., later, 10)])
            proof = p.compare(mark(3.))
            self.assertEqual("no_equal_sum", proof["result"])
            self.assertEqual((1., shifted), (proof["all_preceding"], proof["plus_100_ms"]))
            self.assertEqual(0, p.consumed)

    def test_no_nearest_fit_reset_or_inferred_decrease(self):
        for obs, status in ((mark(1.0000001), "no_equal_sum"), (mark(2., previous=3.), "nonincrease"),
                            (mark(1., ambiguous=True), "ambiguous_target"), (mark(1., previous=1.), "nonincrease")):
            p = Prefix([hit()])
            self.assertEqual(status, p.compare(obs)["result"])
            self.assertEqual(0, p.consumed)
            self.assertEqual("prior_unresolved", p.compare(mark(1., at=120, cast=2))["result"])
        self.assertEqual("no_preceding_call", Prefix([]).compare(mark(3.))["result"])

    def test_malformed_amounts_or_disordered_ranges(self):
        for calls in ([hit(2), hit(3)], [hit(20), hit(1)], [hit(1), hit(10, ms=90)],
                      [hit(1), hit(10, packet=1)], [Contribution(10, 8, 10, 1, 2.)],
                      [hit(amount=math.inf)], [hit(amount=math.nan)], [hit(amount=-1.)], [hit(amount=0.)]):
            with self.assertRaises(WireError):
                Prefix(calls)
        with self.assertRaises(WireError):
            Prefix([hit(amount=3.e38), hit(16, 3.e38)]).compare(mark(3.e38))

    def test_counter_and_packet_order_cannot_go_backwards(self):
        for bad in (mark(3., at=100, previous=1.), mark(3., at=101, previous=1., packet=8),
                    mark(3., at=101, previous=1., ms=200)):
            p = Prefix([hit(1), hit(10, 2.)])
            p.compare(mark(1.))
            with self.assertRaises(WireError):
                p.compare(bad)
