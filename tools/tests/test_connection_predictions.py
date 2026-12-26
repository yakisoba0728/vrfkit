"""Predictions from owner histories without using checkpoint votes as inputs."""
from __future__ import annotations

import unittest
from collections import Counter

import support  # noqa: F401  (puts tools/ on sys.path)
from connection_history import History
from connection_predictions import compare
from test_connection_history import available, owned, read, ref
from test_connection_scope import OWNER, PLAYER, TWO
from test_connection_windows import entry
from wire_bits import WireError


def full(time, *, afk=1, status=1):
    return available(2, [entry(29, 0, (1, 2, 3), afk=afk, status=status),
                         entry(29, 1, (1, 2, 3), afk=0, status=4, subject=TWO)], time)


def owner(time, controller):
    return dict(ref(OWNER, 16, controller), time_ms=time, packet_id=time)


def check(history, at=100, index=0):
    return read(history, [*owned(at, second=True), full(at)], index)


class FakeTimeline:
    def __init__(self, snapshots):
        self.snapshots = snapshots

    def at(self, time_ms):
        return self.snapshots.get(time_ms, {})


class ComparisonTests(unittest.TestCase):
    def test_same_tick_uses_last_owner_and_different_base_keeps_its_value(self):
        history = History({8: 0, 12: 0})
        rows = [*owned(second=True), full(40, afk=0, status=4), owner(50, 0), owner(50, 14), owner(2050, 0)]
        read(history, rows)
        counts = check(history, 50)
        self.assertEqual((counts["base_aligned"], counts["base_checked"]), (1, 2))
        for kind in ("predicted_base_", "predicted_owner_"):
            self.assertEqual((counts[kind + "checked"], counts[kind + "agree"]), (2, 2))
            self.assertEqual((counts[kind + "nondefault"], counts[kind + "nondefault_agree"]), (1, 1))
            for key in ("missing", "conflict", "earlier", "later", "rotated"):
                self.assertEqual(counts[kind + key], 0, key)
        self.assertEqual(counts["predicted_base_aligned_miss"], 1)
        self.assertEqual(counts["predicted_base_aligned_miss_agree"], 1)
        self.assertEqual(counts["predicted_base_aligned_miss_rotated"], 0)
        self.assertEqual(counts["predicted_base_aligned_miss_nondefault"], 1)
        self.assertEqual(counts["predicted_base_aligned_miss_nondefault_agree"], 1)

    def test_snapshot_cannot_supply_votes_to_itself_or_another_snapshot(self):
        history = History({8: 0, 12: 0})
        read(history, [*owned(second=True), full(40), owner(50, 0)])
        first = check(history, 50)
        second = check(history, 51, 1)
        for counts in (first, second):
            self.assertEqual(counts["base_owner_agree"], 2)
            self.assertEqual(counts["predicted_owner_missing"], 2)
            self.assertEqual(counts["predicted_base_missing"], 2)
            self.assertEqual(counts["predicted_base_agree"], 0)
        self.assertEqual(history.timeline.at(51), {})
        earlier = check(history, 49, 2)
        self.assertEqual(earlier["predicted_base_agree"], 2)

    def test_availability_is_not_inferred_from_a_later_owner(self):
        history = History({8: 0, 12: 0})
        read(history, [ref(PLAYER, 8), *owned(second=True)[2:], owner(2050, 14)])
        counts = check(history, 50)
        self.assertEqual(counts["predicted_base_later"], 2)
        self.assertEqual(counts["predicted_base_earlier"], 0)
        self.assertEqual(counts["predicted_base_missing"], 2)
        self.assertEqual(counts["predicted_base_agree"], 0)
        counts = check(history, 4050, 1)
        self.assertEqual((counts["predicted_base_earlier"], counts["predicted_owner_earlier"]), (2, 2))

    def test_disagreement_with_a_second_main_owner_is_never_a_match(self):
        history = History({8: 0, 12: 0})
        read(history, owned(second=True))
        history.timeline.owner(30, 100, 44, 18)
        history.timeline.array(31, 101, 44, ((8, False, 4), (12, False, 4)))
        counts = check(history)
        self.assertEqual(counts["predicted_base_checked"], 2)
        self.assertEqual(counts["predicted_base_conflict"], 1)
        self.assertEqual(counts["predicted_owner_conflict"], 1)
        self.assertEqual(counts["predicted_base_missing"], 0)
        self.assertEqual(counts["predicted_base_agree"], 1)
        self.assertEqual(counts["predicted_base_nondefault_agree"], 0)
        self.assertEqual(counts["predicted_base_rotated"], 0)

    def test_compare_falls_back_for_timeline_without_pairs(self):
        timeline = FakeTimeline({
            100: {8: ({"afk": False, "status": 4},)},
            2100: {8: ({"afk": True, "status": 2},)},
        })
        counts = Counter()
        compare(counts, "base", timeline, 100, {8: (False, 4)}, {}, 2000)
        self.assertEqual((counts["predicted_base_checked"], counts["predicted_base_agree"]), (1, 1))
        self.assertEqual(counts["predicted_base_later"], 0)

    def test_new_controller_requires_a_player_in_the_existing_array(self):
        for addition in ([owner(60, 22)], [ref(PLAYER, 12, 18), owner(60, 18)]):
            with self.assertRaises(WireError):
                read(History({8: 0, 12: 0}), [*owned(), *addition])


if __name__ == "__main__":
    unittest.main()
