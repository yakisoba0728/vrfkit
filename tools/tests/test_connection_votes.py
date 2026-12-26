"""Synthetic time, order and witness tests for connection_votes.Timeline."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from connection_votes import Timeline
from wire_bits import WireError

A, B, C, D = 2, 4, 6, 8
X, Y, Z = 10, 12, 14
KEYS = ("actor_net_guid", "controller_net_guid", "owner_row_ordinal",
        "owner_time_ms", "array_row_ordinal", "array_time_ms", "index", "afk", "status")


def slot(player, afk=False, status=1):
    return (player, afk, status)


class TestTimeline(unittest.TestCase):
    def test_ownership_alone_never_returns_a_future_array(self):
        line = Timeline()
        line.owner(10, 0, B, 100)
        self.assertEqual((line.times(), line.at(10)), ((10,), {}))
        line.array(12, 1, B, (slot(X),))
        line.array(13, 2, A, (slot(X),))
        line.owner(18, 3, A, 102)
        self.assertEqual(line.times(), (10, 12, 13, 18))
        self.assertEqual(line.at(11), {})
        self.assertEqual([v["actor_net_guid"] for v in line.at(18)[X]], [A, B])

    def test_first_coordinates_reject_bool_and_negative_values(self):
        for bad in (True, False, 0.5, -1, "0"):
            line = Timeline()
            with self.subTest(bad=bad), self.assertRaises(WireError):
                line.owner(bad, 0, A, 100)
            with self.subTest(bad=bad), self.assertRaises(WireError):
                line.array(0, bad, A, (slot(X),))
            self.assertEqual(line.times(), ())

    def test_before_first_and_times(self):
        line = Timeline()
        self.assertEqual(line.times(), ())
        self.assertEqual(line.at(0), {})
        line.owner(20, 0, A, 100)
        line.array(20, 1, A, (slot(X),))
        self.assertEqual(line.at(-1), {})
        self.assertEqual(line.at(19), {})
        self.assertEqual(line.times(), (20,))
        self.assertEqual(line.at(20)[X][0]["owner_row_ordinal"], 0)

    def test_time_ties_use_highest_ordinal_on_each_stream(self):
        line = Timeline()
        line.owner(10, 0, A, 100)
        line.array(10, 1, A, (slot(X, False, 1),))
        line.owner(10, 2, A, 200)
        line.array(10, 3, A, (slot(Y, True, 4),))
        vote = line.at(10)[Y][0]
        self.assertEqual(vote["controller_net_guid"], 200)
        self.assertEqual(vote["owner_row_ordinal"], 2)
        self.assertEqual(vote["array_row_ordinal"], 3)
        self.assertEqual(vote["array_time_ms"], 10)
        self.assertNotIn(X, line.at(10))

    def test_both_arrival_orders(self):
        early = Timeline()
        early.array(10, 0, A, (slot(X, False, 2),))
        early.owner(10, 1, A, 100)
        late = Timeline()
        late.owner(10, 0, A, 100)
        late.array(10, 1, A, (slot(X, False, 2),))
        early_vote = early.at(10)[X][0]
        late_vote = late.at(10)[X][0]
        for key in ("actor_net_guid", "controller_net_guid", "owner_time_ms",
                    "array_time_ms", "index", "afk", "status"):
            self.assertEqual(early_vote[key], late_vote[key])

    def test_null_clears_and_restores(self):
        line = Timeline()
        line.owner(10, 0, A, 100)
        line.array(10, 1, A, (slot(X), slot(Y, True, 3)))
        self.assertEqual(set(line.at(10)), {X, Y})
        line.owner(20, 2, A, 0)
        self.assertEqual(line.at(20), {})
        self.assertEqual(set(line.at(19)), {X, Y})
        line.owner(30, 3, A, 300)
        self.assertEqual(set(line.at(30)), {X, Y})
        self.assertEqual(line.at(30)[X][0]["controller_net_guid"], 300)

    def test_sparse_history_snapshots(self):
        line = Timeline()
        line.owner(5, 0, A, 100)
        line.array(10, 1, A, (slot(X), slot(Y)))
        line.array(20, 2, A, (slot(Y, True, 4), slot(Z)))
        line.array(30, 3, A, (slot(Z), slot(X, True, 2)))
        self.assertEqual(set(line.at(10)), {X, Y})
        self.assertEqual(line.at(20)[Y][0]["index"], 0)
        self.assertEqual(line.at(20)[Y][0]["afk"], True)
        self.assertEqual(line.at(20)[Z][0]["index"], 1)
        self.assertEqual(line.at(25)[Y][0]["status"], 4)
        self.assertEqual(set(line.at(30)), {Z, X})
        self.assertEqual(line.at(30)[X][0]["index"], 1)

    def test_actor_independence_interleaving_and_disagreement(self):
        line = Timeline()
        line.array(10, 0, B, (slot(X, True, 4),))
        line.owner(20, 1, A, 100)
        line.array(20, 2, A, (slot(X, False, 1),))
        line.owner(25, 3, B, 200)
        votes = line.at(25)[X]
        self.assertEqual([v["actor_net_guid"] for v in votes], [A, B])
        self.assertEqual([v["afk"] for v in votes], [False, True])
        self.assertEqual([v["status"] for v in votes], [1, 4])
        self.assertEqual(len(line.at(20)[X]), 1)
        self.assertEqual(line.at(20)[X][0]["actor_net_guid"], A)

    def test_actor_insertion_order_does_not_change_vote_order(self):
        line = Timeline()
        for ordinal, actor in enumerate((C, B, A)):
            line.owner(10, ordinal * 2, actor, 100)
            line.array(10, ordinal * 2 + 1, actor, (slot(X, status=actor // 2),))
        votes = line.at(10)[X]
        self.assertEqual([v["actor_net_guid"] for v in votes], [A, B, C])
        self.assertEqual([v["status"] for v in votes], [1, 2, 3])

    def test_pairs_matches_at_across_times_and_is_fresh(self):
        line = Timeline()
        line.owner(10, 0, A, 100)
        line.array(10, 1, A, (slot(X, False, 1), slot(Y, True, 4)))
        line.owner(10, 2, B, 200)
        line.array(10, 3, B, (slot(X, True, 2),))
        line.owner(20, 4, A, 0)
        line.array(30, 5, A, (slot(X, False, 1),))
        line.owner(30, 6, B, 300)
        line.array(30, 7, B, (slot(Y, False, 3),))
        for time_ms in (-1, 0, 10, 20, 30, 40):
            with self.subTest(time_ms=time_ms):
                expected = {player: {(v["afk"], v["status"]) for v in votes}
                            for player, votes in line.at(time_ms).items()}
                self.assertEqual(line.pairs(time_ms), expected)
        first = line.pairs(10)
        self.assertIsNot(first, line.pairs(10))
        self.assertIsNot(first[X], line.pairs(10)[X])
        first[X].add((False, 4))
        self.assertEqual(line.pairs(10)[X], {(False, 1), (True, 2)})

    def test_controller_null_on_one_actor_keeps_other(self):
        line = Timeline()
        line.owner(10, 0, A, 100)
        line.array(10, 1, A, (slot(X),))
        line.owner(10, 2, B, 200)
        line.array(10, 3, B, (slot(X),))
        line.owner(20, 4, A, 0)
        self.assertEqual([v["actor_net_guid"] for v in line.at(20)[X]], [B])

    def test_input_output_mutation_and_privacy(self):
        line = Timeline()
        slots = [[X, False, 1]]
        line.owner(10, 0, A, 100)
        line.array(10, 1, A, slots)
        slots[0][0] = Y
        slots.append([Z, True, 2])
        first = line.at(10)
        self.assertEqual(set(first), {X})
        first[X][0]["controller_net_guid"] = 999
        first[X][0]["status"] = 4
        second = line.at(10)
        self.assertEqual(second[X][0]["controller_net_guid"], 100)
        self.assertEqual(second[X][0]["status"], 1)
        self.assertEqual(tuple(second[X][0]), KEYS)
        self.assertTrue(all(type(v) is not str for vote in second[X] for v in vote.values()))
        self.assertFalse(hasattr(line, "accounts"))

    def test_at_arbitrary_earlier_later_queries_repeat(self):
        line = Timeline()
        line.owner(10, 0, A, 100)
        line.array(10, 1, A, (slot(X),))
        line.owner(30, 2, A, 300)
        line.array(30, 3, A, (slot(Y),))
        self.assertEqual(line.at(5), {})
        self.assertEqual(set(line.at(10)), {X})
        self.assertEqual(set(line.at(20)), {X})
        self.assertEqual(set(line.at(30)), {Y})
        self.assertEqual(set(line.at(100)), {Y})
        self.assertEqual(line.at(20), line.at(20))
        self.assertIsNot(line.at(20), line.at(20))
        self.assertIsNot(line.at(20)[X][0], line.at(20)[X][0])

    def test_rejections_are_atomic(self):
        line = Timeline()
        line.owner(10, 0, A, 100)
        line.array(10, 1, A, (slot(X),))
        bad_calls = [
            lambda: line.owner(True, 2, A, 100),
            lambda: line.owner(-1, 2, A, 100),
            lambda: line.owner(10, True, A, 100),
            lambda: line.owner(10, -1, A, 100),
            lambda: line.owner(10, 2, 0, 100),
            lambda: line.owner(10, 2, 3, 100),
            lambda: line.owner(10, 2, 0x100000000, 100),
            lambda: line.owner(10, 2, A, 1),
            lambda: line.owner(10, 2, A, -2),
            lambda: line.owner(10, 2, A, 0x100000000),
            lambda: line.owner(10, 2, A, True),
            lambda: line.owner(10, 0, A, 200),
            lambda: line.owner(10, 1, A, 200),
            lambda: line.owner(9, 2, A, 200),
            lambda: line.array(10, 2, A, ()),
            lambda: line.array(10, 2, A, (slot(X), slot(Y), slot(Z), slot(A), slot(B), slot(C), slot(D))),
            lambda: line.array(10, 2, A, (slot(X), slot(X))),
            lambda: line.array(10, 2, A, ((X, 0, 1),)),
            lambda: line.array(10, 2, A, ((X, False, 0),)),
            lambda: line.array(10, 2, A, ((X, False, 5),)),
            lambda: line.array(10, 2, A, ((X, False, True),)),
            lambda: line.array(10, 2, A, ((True, False, 1),)),
            lambda: line.array(10, 2, A, ((0, False, 1),)),
            lambda: line.array(10, 2, A, ((11, False, 1),)),
            lambda: line.array(10, 2, A, ((X, False),)),
            lambda: line.at(True),
            lambda: line.at("10"),
            lambda: line.pairs(True),
            lambda: line.pairs("10"),
        ]
        for call in bad_calls:
            with self.assertRaises(WireError) as raised:
                call()
            self.assertLess(len(str(raised.exception)), 32)
        self.assertEqual(line.times(), (10,))
        self.assertEqual(set(line.at(10)), {X})
        self.assertEqual(line.at(10)[X][0]["owner_row_ordinal"], 0)
        line.owner(11, 2, A, 200)
        self.assertEqual(line.at(11)[X][0]["owner_row_ordinal"], 2)

    def test_rejected_first_write_does_not_consume_ordinal_or_time(self):
        line = Timeline()
        with self.assertRaises(WireError):
            line.owner(10, 0, A, 1)
        with self.assertRaises(WireError):
            line.array(10, 0, A, (slot(X), slot(X)))
        line.owner(10, 0, A, 100)
        line.array(10, 1, A, (slot(X),))
        self.assertEqual(line.times(), (10,))
        self.assertEqual(line.at(10)[X][0]["owner_row_ordinal"], 0)

    def test_repeated_timings_are_stable(self):
        line = Timeline()
        line.array(10, 0, A, (slot(X),))
        line.owner(10, 1, A, 100)
        line.owner(10, 2, A, 200)
        line.array(10, 3, A, (slot(X, True, 3),))
        snapshot = line.at(10)
        for _ in range(50):
            self.assertEqual(line.at(10), snapshot)
        self.assertEqual(line.times(), (10,))
