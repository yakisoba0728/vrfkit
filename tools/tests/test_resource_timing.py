"""Clock comparisons, including delayed and multi-location observations."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from resource_timing import Spending
from test_resource_history import sample
from test_resource_intervals import clock
from test_resource_links import cast


def observed(i, phase=1000., buy=1100., first=1300, seconds=1., **kw):
    q = cast(i, t=first, **kw)
    q["values"]["cast_time"] = seconds
    def origin(t):
        return None if t is None else dict(projected_ms=t)
    return dict(q, clock=dict(reported_phase=origin(phase), buy_end=origin(buy)))


def link(**changes):
    return {**dict(body=dict(character_net_guid=80, player_state_net_guid=90), inventory=dict(slot=3),
                   round=0, resource_row_ordinal=20), **changes}


def spend(**changes):
    return {**sample(20, t=1000), "difference": -2, **changes}


class Timing(unittest.TestCase):
    def test_phase_origin_and_buy_end_are_comparisons_without_nearest_assignment(self):
        data = [observed(0), observed(1, 968., 3000., first=1000), observed(2, 1032., 1005., first=999),
                observed(3, 1032.125, 967.875), observed(4, 2999., None),
                observed(5, None, None), dict(observed(6), clock=None)]
        ticks = [clock(100, 999, .999), clock(101, 1000, 1.), clock(102, 1001, 1.01)]
        out = Spending(data, ticks).compare(spend(), link())
        self.assertEqual(out["resource_row_ordinal"], 20)
        self.assertTrue(out["eligible"])
        self.assertEqual(out["decrease"], 2)
        self.assertEqual(out["reported_phase"], [0, 1, 2])
        self.assertEqual(out["buy_end"], [2])
        self.assertEqual(out["shifted_reported_phase"], [4])
        self.assertEqual(out["shifted_buy_end"], [1])
        rows = out["observations"]
        self.assertEqual([r["cast_index"] for r in rows], list(range(7)))
        self.assertEqual([r["observation_lag_ms"] for r in rows[:3]], [300, 0, -1])
        self.assertEqual([r["reported_delta_ms"] for r in rows], [0., -32., 32., 32.125, 1999., None, None])
        self.assertEqual([r["buy_end_delta_ms"] for r in rows[:3]], [100., 2000., 5.])
        self.assertEqual(rows[0]["game_elapsed"]["row_ordinal"], 101)
        self.assertTrue(rows[0]["game_elapsed"]["equal"])
        self.assertFalse(rows[0]["game_elapsed"]["previous_equal"])
        self.assertFalse(rows[0]["game_elapsed"]["next_equal"])

    def test_candidates_require_all_four_binding_keys(self):
        records = [observed(0, actor=82), observed(1, state=92), observed(2, number=1),
                   observed(3, index=4), observed(4)]
        timing = Spending(records, [])
        result = timing.compare(spend(), link())
        self.assertEqual(result["reported_phase"], [4])
        self.assertIsNone(result["observations"][0]["game_elapsed"]["equal"])
        for key in ("body", "inventory", "round"):
            result = timing.compare(spend(), link(**{key: None}))
            self.assertFalse(result["eligible"])
            self.assertEqual(result["observations"], [])
        self.assertEqual(timing.compare(spend(), link(round=1))["reported_phase"], [2])

    def test_only_declared_resource_decreases_qualify(self):
        timing = Spending([], [])
        for kw in (dict(status="resource_actor"), dict(field_name="ChargesBoughtThisRound"),
                   dict(difference=None), dict(difference=0), dict(difference=1)):
            self.assertIsNone(timing.compare(spend(**kw), link()))
        result = timing.compare(spend(difference=-1), link())
        self.assertEqual(result["decrease"], 1)
        self.assertTrue(result["eligible"])
        self.assertEqual(result["reported_phase"], [])
