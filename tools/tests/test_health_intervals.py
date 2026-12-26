"""Compare differences across clocks without filling gaps or clamping deltas."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from health_history import Sections, Intervals
from test_health_history import call, REG, DAMAGE
from test_health_sources import event, HEAL, DECAY, CHANGE


def reset(j, t, net=1., who=80, life=3):
    item = event(fn=CHANGE, seq=j, tm=t)
    item["parameters"].update(NetTimestamp=net, Character=who, RespawnNumber=life)
    return item


class TestIntervals(unittest.TestCase):
    def setUp(self):
        self.sections = Sections(REG)
        self.series = Intervals()

    def step(self, cmd, clock=None):
        balances = self.sections.observe(cmd)
        return self.series.observe(cmd, clock, balances)

    def test_compare_both_clock_differences_and_both_signs(self):
        for i, fn in enumerate((HEAL, DECAY, CHANGE)):
            self.setUp()
            first = reset(1, 50, 3.25) if fn == CHANGE else event(fn=fn, seq=1, tm=50)
            second = reset(2, 70, 3.28125) if fn == CHANGE else event(fn=fn, seq=2, tm=70)
            self.assertIsNone(self.step(first, 10.))
            sign = 1 if fn == HEAL else -1
            second["parameters"]["LifeChangeEvents" if fn == CHANGE else "LifeChangeBySection"][0]["LifeResult"] = 55.
            value = self.step(second, 10.015625)
            self.assertEqual(value, dict(first_row_ordinal=60, previous_row_ordinal=30, section_net_guid=84,
                                         change_for_comparison=2*sign, balance_difference=5.,
                                         replay_ms=20, transform_seconds=0.015625,
                                         net_seconds=0.03125 if i == 2 else None,
                                         per_replay_second=100*sign, per_transform_second=128*sign,
                                         per_net_second=64*sign if i == 2 else None))

    def test_zero_backward_and_incomplete_clock(self):
        for first, last, diff in ((None, 3., None), (2., None, None), (0., 0., 0.), (1., 0., -1.)):
            self.setUp()
            self.assertIsNone(self.step(reset(1, 30, 3.25), first))
            pair = self.step(reset(2, 30, 3.), last)
            self.assertEqual(pair["transform_seconds"], diff)
            self.assertEqual(pair["net_seconds"], -0.25)
            self.assertEqual(pair["replay_ms"], 0)
            for key in ("per_net_second", "per_replay_second", "per_transform_second"):
                self.assertIsNone(pair[key], key)
        self.setUp()
        self.step(reset(1, 40, 0.), 0.)
        value = self.step(reset(2, 100, 0.), 0.25)
        self.assertEqual(value["per_transform_second"], -8.)
        self.assertEqual(value["net_seconds"], 0.)
        self.assertIsNone(value["per_net_second"])

    def test_causer_pawn_controller_and_function_must_match(self):
        for key, val in (("cause", 212), ("pawn", 80), ("controller", 400), ("fn", DECAY)):
            self.setUp()
            self.step(event(seq=1, tm=20), 0.5)
            self.assertIsNone(self.step(event(seq=2, tm=25, **{key: val}), 1.))
        for key in ("cause", "controller", "pawn"):
            for val in (None, 0):
                self.setUp()
                for i in (1, 2):
                    self.assertIsNone(self.step(event(seq=i, tm=5*i, **{key: val}), i/64))
        for life, who in ((4, 80), (3, 0), (3, 11)):
            self.setUp()
            self.step(reset(1, 100), 1.)
            self.assertIsNone(self.step(reset(2, 200, who=who, life=life), 2.))
        for who in (0, 20):
            self.setUp()
            for j in (1, 2):
                self.assertIsNone(self.step(reset(j, 5*j, who=who), float(j)))

    def test_no_crossing_a_different_or_rejected_change(self):
        for other in (call(2, DAMAGE, [(84, 30., -20.)], time=20, channel=7),
                      call(2, HEAL, [], time=20, channel=7, status="unknown"),
                      call(2, CHANGE, [(86, 0., 0.), (84, 50., 0.)], time=20, channel=7)):
            self.setUp()
            self.step(event(seq=1, tm=10), 10.)
            self.sections.observe(other)
            self.assertIsNone(self.step(event(seq=3, tm=30), 11.))
            self.assertEqual(self.step(event(seq=4, tm=40), 12.)["previous_row_ordinal"], 90)

    def test_only_distinct_leading_sections(self):
        for j in (1, 2):
            row = reset(j, j*3)
            change = row["parameters"]["LifeChangeEvents"]
            change.append(dict(change[0], ChangedComponent=86))
            self.step(row, float(j))
        last = reset(3, 12)
        last["parameters"]["LifeChangeEvents"][0]["ChangedComponent"] = 86
        self.assertIsNone(self.step(last, 3.))
        repeated = reset(4, 30)
        values = repeated["parameters"]["LifeChangeEvents"]
        values.append(values[0].copy())
        self.assertIsNone(self.step(repeated, 4.))
        self.assertIsNone(self.step(reset(5, 33), 4.5))
        self.assertIsNone(self.series.observe(reset(7, 37), 10., []))

    def test_interleaved_actors_and_distinct_sections(self):
        self.step(reset(1, 50), 4.)
        other = reset(2, 55)
        other["parameters"]["LifeChangeEvents"][0]["ChangedComponent"] = 86
        self.assertIsNone(self.step(other, 4.5))
        different = reset(3, 58, who=20)
        different.update(actor_net_guid=20)
        self.assertIsNone(self.step(different, 4.75))
        self.assertEqual(self.step(reset(4, 60), 5.)["per_transform_second"], -2.)


if __name__ == "__main__":
    unittest.main()
