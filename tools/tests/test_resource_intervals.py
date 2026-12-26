"""Distinguish an observed flag edge, a new timestamp and an interrupted run."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from resource_history import History
from resource_intervals import Amounts, cooldowns
from test_ability_resources import COOL, EARLY, SIGNATURE, opening, reader
from test_resource_history import sample
from wire_bits import WireError


def cool(i, t, h, v, **kw):
    return sample(i, COOL, h, v, t=t, **kw)


def make(rows, clocks=()):
    history = History(rows, Actors([opening()]))
    return list(cooldowns(history, Amounts(history), clocks))


def clock(i, t, value):
    return dict(physical_row_ordinal=i, time_ms=t, value=value)


class Intervals(unittest.TestCase):
    def test_same_time_rewrite_flags_prior_duration_and_shifted_controls(self):
        rows = [sample(1, val=2), cool(2, 111, 2, 40.), cool(3, 111, 4, False),
                cool(4, 111, 5, True), sample(5, val=0, t=120), cool(6, 120, 3, 10.),
                cool(7, 120, 4, True), sample(8, val=1, t=40123), cool(9, 40123, 3, 50.001),
                cool(10, 40124, 2, 30.), cool(11, 40124, 5, False), sample(12, val=0, t=42123),
                cool(13, 80122, 4, False), sample(14, val=1, t=80122), cool(15, 80122, 4, False)]
        first, second = make(rows, [clock(90, 119, 9.), clock(91, 120, 10.), clock(92, 121, 11.)])
        self.assertEqual((first["stamp_row_ordinal"], first["time_ms"], first["timestamp"]), (6, 120, 10.))
        self.assertEqual(first["active_before"], dict(row_ordinal=3, value=False))
        self.assertEqual(first["pause_before"], dict(row_ordinal=4, value=True))
        self.assertEqual(first["flags_at_start"], [dict(row_ordinal=7, value=True)])
        self.assertEqual(first["duration"], dict(row_ordinal=2, value=40., difference_ms=3.))
        self.assertIsNone(first["deprecated_duration"])
        self.assertEqual(first["world"]["row_ordinal"], 91)
        self.assertTrue(first["world"]["equal"])
        self.assertFalse(first["world"]["previous_equal"])
        self.assertFalse(first["world"]["next_equal"])
        self.assertEqual(first["reason"], "rewrite")
        self.assertEqual((first["end_row_ordinal"], first["end_ms"], first["elapsed_ms"]), (9, 40123, 40003))
        self.assertAlmostEqual(first["timestamp_gap"], 40.001)
        self.assertEqual(first["start_amounts"], [dict(row_ordinal=5, object_net_guid=22, value=0, difference=-2)])
        self.assertEqual(first["end_amounts"], [dict(row_ordinal=8, object_net_guid=22, value=1, difference=1)])
        self.assertEqual(first["shifted_amounts"], [dict(row_ordinal=12, object_net_guid=22, value=0, difference=-1)])
        self.assertEqual(second["active_before"], dict(row_ordinal=7, value=True))
        self.assertEqual(second["pause_before"], dict(row_ordinal=4, value=True))
        self.assertEqual(second["flags_at_start"], [])
        self.assertEqual(second["reason"], "inactive")
        self.assertEqual(second["end_row_ordinal"], 13)
        self.assertEqual(second["duration"], dict(row_ordinal=2, value=40., difference_ms=-1.))
        self.assertIsNone(second["world"]["equal"])
        self.assertIsNone(second["timestamp_gap"])
        self.assertEqual(second["end_amounts"][0]["difference"], 1)
        self.assertEqual(second["shifted_amounts"], [])

    def test_components_and_deprecated_durations_are_separate(self):
        rows = [cool(1, 110, 7, 45., decoder=reader(build=EARLY)), cool(2, 110, 2, 20.),
                cool(3, 110, 3, 0.5, obj=30), cool(4, 110, 3, 0.5), cool(5, 110, 4, True),
                cool(6, 111, 4, False), cool(7, 112, 4, False, obj=30)]
        first, second = make(rows)
        self.assertEqual(first["object_net_guid"], 30)
        self.assertEqual(first["end_row_ordinal"], 7)
        self.assertEqual(first["flags_at_start"], [])
        self.assertIsNone(first["duration"])
        self.assertIsNone(first["deprecated_duration"])
        self.assertIsNone(first["pause_before"])
        self.assertIsNone(first["active_before"])
        self.assertEqual(second["end_row_ordinal"], 6)
        self.assertEqual(second["duration"], dict(row_ordinal=2, value=20., difference_ms=-19999.))
        self.assertEqual(second["deprecated_duration"], dict(row_ordinal=1, value=45., difference_ms=-44999.))
        self.assertEqual(second["end_amounts"], [])

    def test_errors_interrupt_while_missing_end_remains_open(self):
        for bad in (dict(actor_net_guid=26), dict(obj=22), dict(value_bool=True), dict(handle=8)):
            rows = [cool(1, 110, 3, 1.), cool(2, 111, 4, False, **bad),
                    cool(3, 112, 4, False), cool(4, 112, 3, 2.), cool(5, 112, 4, True)]
            first, last = make(rows)
            self.assertEqual(first["reason"], "interrupted")
            self.assertEqual(first["rejected_row_ordinal"], 2)
            self.assertEqual(last["reason"], "unclosed")
            self.assertIsNone(last["rejected_row_ordinal"])
            for record in (first, last):
                for key in ("elapsed_ms", "end_row_ordinal", "end_ms", "end_amounts", "shifted_amounts"):
                    self.assertIsNone(record[key])

    def test_flag_only_has_no_start_and_timestamp_only_has_no_flag(self):
        self.assertEqual(make([cool(1, 110, 4, True), cool(2, 111, 4, False)]), [])
        self.assertEqual(make([cool(1, 110, 3, 8., value_f64=7.)]), [])
        row, = make([cool(1, 110, 2, 40.), cool(2, 110, 3, 8.)], [clock(1, 110, 8.), clock(2, 110, 8.)])
        self.assertIsNone(row["duration"]["difference_ms"])
        self.assertIsNone(row["active_before"])
        self.assertEqual(row["flags_at_start"], [])
        self.assertEqual(row["world"]["samples"], 2)
        self.assertIsNone(row["world"]["equal"])

    def test_a_later_error_only_interrupts_the_current_timestamp(self):
        rows = [cool(1, 110, 3, 4.), cool(2, 111, 3, 5.), cool(3, 112, 4, True, bit_count=2)]
        first, last = make(rows)
        self.assertEqual(first["reason"], "rewrite")
        self.assertEqual(last["reason"], "interrupted")
        self.assertEqual(last["rejected_row_ordinal"], 3)
        self.assertIsNone(last["end_row_ordinal"])

    def test_multi_component_and_zero_deltas_are_visible(self):
        rows = [sample(1), sample(2, t=111), sample(3, SIGNATURE, val=1, t=111),
                sample(4, SIGNATURE, 9, 1, t=111), sample(5, t=111, value_i64=0)]
        index = Amounts(History(rows, Actors([opening()])))
        self.assertEqual(index.at(20, 111), [dict(row_ordinal=2, object_net_guid=22, value=1, difference=0),
                                            dict(row_ordinal=3, object_net_guid=24, value=1, difference=None)])
        self.assertEqual(index.at(20, 111, 24), [dict(row_ordinal=3, object_net_guid=24, value=1, difference=None)])
        self.assertEqual(index.at(22, 111), [])

    def test_finite_wire_values_must_also_have_finite_comparisons(self):
        with self.assertRaisesRegex(WireError, "resource_time_overflow"):
            make([cool(1, 110, 3, -1e308)], [clock(1, 110, 1e308)])
        for rows in ([cool(1, 110, 2, 1e307), cool(2, 111, 3, 1.), cool(3, 112, 4, False)],
                     [cool(1, 110, 3, -1e308), cool(2, 111, 3, 1e308)]):
            with self.assertRaisesRegex(WireError, "resource_time_overflow"):
                make(rows)
