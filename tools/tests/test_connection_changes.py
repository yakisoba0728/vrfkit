"""Synthetic tests for connection change emission."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from connection_changes import VOTE_KEYS, changes
from wire_bits import WireError


def vote(actor=20, controller=8, owner_ordinal=1, owner_time=10,
         array_ordinal=2, array_time=10, index=0, afk=False, status=4):
    return {
        "actor_net_guid": actor,
        "controller_net_guid": controller,
        "owner_row_ordinal": owner_ordinal,
        "owner_time_ms": owner_time,
        "array_row_ordinal": array_ordinal,
        "array_time_ms": array_time,
        "index": index,
        "afk": afk,
        "status": status,
    }


CHANGE_KEYS = {"time_ms", "player_state_net_guid", "kind", "afk", "status", "votes"}


class FakeTimeline:
    def __init__(self, snapshots=None, times=None):
        self.snapshots = {} if snapshots is None else snapshots
        self._times = tuple(sorted(self.snapshots)) if times is None else times
        self.calls = []

    def times(self):
        self.calls.append("times")
        return self._times

    def at(self, time_ms):
        self.calls.append(("at", time_ms))
        return self.snapshots[time_ms]


class ChangesTests(unittest.TestCase):
    def test_empty_timeline_and_empty_snapshots(self):
        timeline = FakeTimeline()
        self.assertEqual(list(changes(timeline, (8,))), [])
        self.assertEqual(timeline.calls, ["times"])
        timeline = FakeTimeline({5: {}})
        self.assertEqual(list(changes(timeline, (8,))), [])
        self.assertEqual(timeline.calls, ["times", ("at", 5)])

    def test_observer_not_in_players_is_ignored(self):
        observer = vote(actor=24, controller=8, owner_ordinal=3, owner_time=10,
                        array_ordinal=4, array_time=10, status=2)
        player = vote(actor=20, owner_ordinal=1, array_ordinal=2, status=4)
        timeline = FakeTimeline({10: {8: (player,), 14: (observer,)}})
        rows = list(changes(timeline, (8,)))
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["player_state_net_guid"], 8)
        self.assertEqual(rows[0]["kind"], "consensus")
        self.assertEqual(rows[0]["afk"], False)
        self.assertEqual(rows[0]["status"], 4)
        self.assertEqual(rows[0]["votes"], [player])

    def test_consensus_conflict_disappearance_reappearance(self):
        consensus = (
            vote(actor=20, owner_ordinal=1, array_ordinal=2),
            vote(actor=24, owner_ordinal=3, array_ordinal=4),
        )
        conflict = (
            vote(actor=20, owner_ordinal=1, array_ordinal=2, status=4),
            vote(actor=24, owner_ordinal=3, array_ordinal=4, afk=True, status=1),
        )
        timeline = FakeTimeline({
            10: {8: consensus},
            20: {8: conflict},
            30: {},
            40: {8: (vote(actor=28, owner_ordinal=5, array_ordinal=6,
                           afk=True, status=1),)},
        })
        rows = list(changes(timeline, (8,)))
        self.assertEqual([row["time_ms"] for row in rows], [10, 20, 30, 40])
        self.assertEqual([row["kind"] for row in rows],
                         ["consensus", "conflict", "missing", "consensus"])
        self.assertEqual((rows[0]["afk"], rows[0]["status"]), (False, 4))
        self.assertEqual(rows[0]["votes"], list(consensus))
        self.assertEqual((rows[1]["afk"], rows[1]["status"]), (None, None))
        self.assertEqual(rows[1]["votes"], list(conflict))
        self.assertEqual(rows[2]["votes"], [])
        self.assertEqual((rows[2]["afk"], rows[2]["status"]), (None, None))
        self.assertEqual((rows[3]["afk"], rows[3]["status"]), (True, 1))
        for row in rows:
            self.assertEqual(set(row), CHANGE_KEYS)

    def test_repeated_pairs_from_changing_actors_do_not_emit(self):
        timeline = FakeTimeline({
            10: {8: (vote(actor=20, owner_ordinal=1, array_ordinal=2),)},
            20: {8: (vote(actor=24, owner_ordinal=3, array_ordinal=4),)},
            30: {8: (
                vote(actor=24, owner_ordinal=3, array_ordinal=4),
                vote(actor=28, owner_ordinal=5, array_ordinal=6),
            )},
            40: {8: (
                vote(actor=24, owner_ordinal=3, array_ordinal=4,
                     afk=True, status=1),
            )},
        })
        rows = list(changes(timeline, (8,)))
        self.assertEqual([row["time_ms"] for row in rows], [10, 40])
        self.assertEqual(rows[0]["votes"],
                         [vote(actor=20, owner_ordinal=1, array_ordinal=2)])
        self.assertEqual(rows[1]["kind"], "consensus")
        self.assertEqual((rows[1]["afk"], rows[1]["status"]), (True, 1))

    def test_equal_time_player_order_and_single_times_call(self):
        timeline = FakeTimeline({
            10: {
                8: (vote(actor=20, owner_ordinal=1, array_ordinal=2),),
                12: (vote(actor=24, owner_ordinal=3, array_ordinal=4,
                          afk=True, status=2),),
                16: (vote(actor=28, owner_ordinal=5, array_ordinal=6,
                          status=3),),
            },
            20: {
                8: (vote(actor=20, owner_ordinal=1, array_ordinal=2),),
                12: (vote(actor=24, owner_ordinal=3, array_ordinal=4,
                          afk=True, status=2),),
                16: (vote(actor=28, owner_ordinal=5, array_ordinal=6,
                          status=3),),
            },
        })
        rows = list(changes(timeline, (12, 8, 16)))
        self.assertEqual([(row["time_ms"], row["player_state_net_guid"])
                          for row in rows], [(10, 12), (10, 8), (10, 16)])
        self.assertEqual(timeline.calls, ["times", ("at", 10), ("at", 20)])

    def test_repeated_timestamps_fold_to_one_emission_per_time(self):
        timeline = FakeTimeline({
            10: {8: (vote(actor=20, owner_ordinal=1, array_ordinal=2,
                          owner_time=10, array_time=10),)},
            20: {8: (vote(actor=20, owner_ordinal=1, array_ordinal=2,
                          owner_time=20, array_time=20),)},
        })
        rows = list(changes(timeline, (8,)))
        self.assertEqual([row["time_ms"] for row in rows], [10])
        self.assertEqual(timeline.calls, ["times", ("at", 10), ("at", 20)])

    def test_emitted_votes_are_copies_isolated_from_source_and_each_other(self):
        source = vote(actor=20, owner_ordinal=1, array_ordinal=2)
        timeline = FakeTimeline({
            10: {8: (source,)},
            20: {},
            30: {8: (source,)},
        })
        rows = list(changes(timeline, (8,)))
        self.assertEqual([row["kind"] for row in rows],
                         ["consensus", "missing", "consensus"])
        self.assertIsNot(rows[0]["votes"][0], source)
        self.assertIsNot(rows[0]["votes"][0], rows[2]["votes"][0])
        rows[0]["votes"][0]["status"] = 1
        rows[0]["votes"][0]["extra"] = "no"
        rows[0]["votes"].append("x")
        rows[0]["kind"] = "conflict"
        self.assertEqual(source, vote(actor=20, owner_ordinal=1, array_ordinal=2))
        self.assertEqual(rows[2]["kind"], "consensus")
        self.assertEqual(rows[2]["votes"],
                         [vote(actor=20, owner_ordinal=1, array_ordinal=2)])
        self.assertEqual(rows[1]["votes"], [])

    def test_each_snapshot_is_copied_before_yielding_its_first_change(self):
        other = vote(actor=24)
        stream = changes(FakeTimeline({10: {8: (vote(),), 14: (other,)}}), (8, 14))
        self.assertEqual(next(stream)["player_state_net_guid"], 8)
        other["status"] = 3
        self.assertEqual(next(stream)["votes"], [vote(actor=24)])

    def test_emitted_vote_key_order_follows_canonical_keys(self):
        source = dict(reversed(list(vote(actor=20, owner_ordinal=1,
                                         array_ordinal=2).items())))
        rows = list(changes(FakeTimeline({10: {8: (source,)}}), (8,)))
        self.assertEqual(list(rows[0]["votes"][0]), list(VOTE_KEYS))


class ValidationTests(unittest.TestCase):
    def assert_invalid(self, timeline, players=(8,)):
        with self.assertRaises(WireError) as caught:
            list(changes(timeline, players))
        self.assertEqual(str(caught.exception), "connection_changes")

    def assert_bad_vote(self, bad):
        self.assert_invalid(FakeTimeline({10: {8: (bad,)}}))

    def test_invalid_players(self):
        timeline = FakeTimeline()
        for players in ([8], (), (8, 8), (7,), (0,), (-2,), (1 << 32,),
                        (True,), ("8",), tuple(range(2, 26, 2))):
            self.assert_invalid(timeline, players)

    def test_invalid_timeline_shape_and_times(self):
        class NoMethods:
            pass

        class BadTimes:
            def times(self):
                return [10]

            def at(self, time_ms):
                return {}

        class RaisingTimes:
            def times(self):
                raise RuntimeError("x")

            def at(self, time_ms):
                return {}

        class RaisingAt:
            def times(self):
                return (10,)

            def at(self, time_ms):
                raise RuntimeError("x")

        self.assert_invalid(NoMethods())
        self.assert_invalid(BadTimes())
        self.assert_invalid(RaisingTimes())
        self.assert_invalid(RaisingAt())
        for times in ((10, 10), (20, 10), (-1,), (True,), ("10",), (10.0,)):
            snapshots = {10: {}, 20: {}}
            self.assert_invalid(FakeTimeline(snapshots, times=times))
        for snapshot in ([], (), None):
            self.assert_invalid(FakeTimeline({10: snapshot}))

    def test_invalid_vote_keys_and_types(self):
        base = vote()
        missing = dict(base)
        missing.pop("afk")
        extra = dict(base)
        extra["private"] = "x"
        for bad in (missing, extra, [], "vote", None):
            self.assert_bad_vote(bad)
        for key, value in (
                ("actor_net_guid", 0), ("actor_net_guid", 21),
                ("actor_net_guid", True), ("actor_net_guid", 1 << 32),
                ("actor_net_guid", -2),
                ("controller_net_guid", 0), ("controller_net_guid", 9),
                ("owner_row_ordinal", -1), ("owner_row_ordinal", True),
                ("owner_row_ordinal", 1.0),
                ("array_row_ordinal", -1), ("array_row_ordinal", "2"),
                ("owner_time_ms", -1), ("owner_time_ms", 11),
                ("owner_time_ms", True),
                ("array_time_ms", -1), ("array_time_ms", 11),
                ("array_time_ms", 10.0),
                ("index", -1), ("index", 6), ("index", True), ("index", "0"),
                ("afk", 0), ("afk", 1), ("afk", None), ("afk", "false"),
                ("status", 0), ("status", 5), ("status", True),
                ("status", "4")):
            bad = dict(base)
            bad[key] = value
            self.assert_bad_vote(bad)
        same_ordinal = dict(base)
        same_ordinal["array_row_ordinal"] = same_ordinal["owner_row_ordinal"]
        self.assert_bad_vote(same_ordinal)

    def test_unchanged_later_snapshot_still_validates_votes(self):
        valid = vote(actor=20, owner_ordinal=1, array_ordinal=2,
                     owner_time=10, array_time=10)
        malformed = dict(valid, status=5)
        timeline = FakeTimeline({10: {8: (valid,)}, 20: {8: (malformed,)}})
        self.assert_invalid(timeline)

    def test_invalid_vote_order_snapshot_keys_and_tuples(self):
        first = vote(actor=24, owner_ordinal=1, array_ordinal=2)
        second = vote(actor=20, owner_ordinal=3, array_ordinal=4)
        same_actor = vote(actor=24, owner_ordinal=3, array_ordinal=4)
        for votes in ((first, second), (first, same_actor)):
            self.assert_invalid(FakeTimeline({10: {8: votes}}))
        for snapshot in (
                {7: (vote(actor=20),)},
                {0: (vote(actor=20),)},
                {True: (vote(actor=20),)},
                {1 << 32: (vote(actor=20),)},
                {8: []},
                {8: ()},
                {8: (vote(actor=20), vote(actor=20))},
                {8: (vote(actor=20),), 14: (vote(actor=24, status=5),)}):
            self.assert_invalid(FakeTimeline({10: snapshot}))


if __name__ == "__main__":
    unittest.main()
