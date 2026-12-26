"""Count earlier body resets without guessing across invalid writes or scopes."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import life_history as hist
from wire_bits import WireError


def reset(i, t, p, who=80, **kw):
    return dict(first_row_ordinal=i, last_row_ordinal=i+3, time_ms=t, packet_id=p,
                target=dict(character_net_guid=who), function="MulticastResetForRespawn",
                status="decoded", **kw)


def inv(i, t, p, value, who=80, obj=82):
    return dict(physical_row_ordinal=i, time_ms=t, packet_id=p, value=value,
                actor_net_guid=who, object_net_guid=obj, status="decoded" if value is not None else "bad")


def history():
    return hist.Index([reset(10, 120, 8), reset(20, 240, 12, 300), reset(30, 270, 13)],
                      [inv(5, 30, 2, 0), inv(18, 120, 9, 1), inv(58, 410, 24, 2)])


class LifeHistory(unittest.TestCase):
    def test_initial_zero_delayed_counter_and_actor_scoped_prefix(self):
        h = history()
        x = h.compare(80, 4, 29, 1, 0)
        self.assertEqual(x["reset_count"], 0)
        self.assertTrue(x["reset_agrees"])
        self.assertIsNone(x["inventory_agrees"])
        self.assertIsNone(x["preceding_reset"])
        x = h.compare(80, 15, 120, 8, 1)
        self.assertEqual(x["preceding_reset"], 10)
        self.assertEqual(x["reset_count"], 1)
        self.assertEqual(x["inventory_row"], 5)
        self.assertTrue(x["reset_agrees"])
        self.assertFalse(x["inventory_agrees"])
        x = h.compare(80, 40, 305, 19, 2)
        self.assertEqual(x["preceding_reset"], 30)
        self.assertEqual(x["inventory_row"], 18)
        self.assertTrue(x["reset_agrees"])
        self.assertFalse(x["inventory_agrees"])
        self.assertEqual(h.compare(300, 40, 305, 19, 2)["reset_count"], 1)
        self.assertTrue(h.compare(80, 62, 410, 25, 2)["inventory_agrees"])
        self.assertFalse(h.compare(80, 62, 410, 25, 3)["reset_agrees"])
        absent = h.compare(80, 62, 410, 25, None)
        self.assertIsNone(absent["inventory_agrees"])
        self.assertIsNone(absent["reset_agrees"])

    def test_scope_failure_and_independent_snapshot_comparison(self):
        h = history()
        self.assertIsNone(h.snapshot(80, 82, 120, 1))
        self.assertIsNone(h.snapshot(80, 82, 270, 2))
        self.assertIsNone(h.snapshot(80, 82, 410, 2))
        self.assertIsNone(h.snapshot(80, 84, 400, 2))
        self.assertIsNone(h.snapshot(80, 82, 0, 0))
        self.assertIsNone(h.snapshot(300, 82, 400, 2))
        x = h.snapshot(80, 82, 400, 2)
        self.assertTrue(x["reset_agrees"])
        self.assertFalse(x["inventory_agrees"])
        self.assertEqual(x["inventory_row"], 18)
        x = h.snapshot(80, 82, 412, 2)
        self.assertTrue(x["inventory_agrees"])
        self.assertTrue(x["reset_agrees"])

    def test_bad_write_cannot_resurrect_a_stale_prefix(self):
        h = hist.Index([reset(10, 120, 8)], [inv(5, 30, 2, 0), inv(18, 120, 9, None)], invalid_from=25)
        self.assertTrue(h.compare(80, 24, 240, 12, 1)["reset_agrees"])
        self.assertIsNone(h.compare(80, 24, 240, 12, 1)["inventory_agrees"])
        self.assertIsNone(h.compare(80, 25, 240, 12, 1)["reset_count"])
        self.assertIsNone(h.compare(80, 30, 240, 12, 1)["reset_agrees"])
        self.assertIsNone(h.snapshot(80, 82, 410, 1))
        bad = hist.Index([], [inv(5, 30, 2, 0), inv(8, 50, 4, None)])
        self.assertIsNone(bad.snapshot(80, 82, 60, 0))
        self.assertIsNone(hist.Index([], [inv(5, 30, 2, 0)], invalid_from=0).snapshot(80, 82, 50, 0))

    def test_packet_or_time_reversal_and_ordinal_overlap(self):
        for i, t, p in ((13, 120, 12), (14, 119, 9), (17, 120, 7), (22, 119, 9), (22, 200, 8)):
            with self.assertRaises(WireError):
                history().compare(80, i, t, p, 1)
        for resets, writes in (([reset(1, 10, 2), reset(4, 30, 3)], []),
                               ([reset(1, 20, 2), reset(5, 19, 3)], []),
                               ([], [inv(4, 20, 5, 0), inv(5, 30, 4, 1)]),
                               ([], [inv(4, 20, 5, 0), inv(4, 30, 6, 1)])):
            with self.assertRaises(WireError):
                hist.Index(resets, writes)
