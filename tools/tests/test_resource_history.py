"""Main counter chains and bidirectional checkpoint comparisons."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from resource_history import History
from test_ability_resources import AIM, BARE, COOL, EQUIP, PATH, SIGNATURE, WALL, opening, reader, value
from wire_bits import WireError


def sample(i, *args, t=110, p=10, decoder=None, **kw):
    return (decoder or reader()).observe(i, value(*args, time_ms=t, packet_id=p, **kw))


def saved(i, *args, t=120, k=4, path=PATH, **kw):
    decoder = reader(actors=[dict(opening(path), time_ms=t, packet_id=1)], scope=k)
    return sample(i, *args, t=t, p=1, decoder=decoder, checkpoint_index=k, checkpoint_id="test", **kw)


def compare(rows, cp, *, actor=None, main=None, t=120):
    snap = Actors([dict(opening(), time_ms=t)] if actor is None else actor)
    history = History(rows, Actors([opening()] if main is None else main))
    written, missing = history.compare(4, snap, iter(cp))
    return list(written), list(missing)


class HistoryTests(unittest.TestCase):
    def test_prior_never_defaults_and_integer_difference_is_signed(self):
        rows = [sample(7, val=2), sample(8, SIGNATURE, val=9), sample(9, h=5, val=1), sample(10, val=0),
                sample(11, val=1), sample(12, h=5, val=0), sample(14, val=1),
                sample(15, AIM, val=0.25), sample(16, AIM, val=0.75),
                sample(17, COOL, 4, True), sample(18, COOL, 4, False)]
        main = History(rows, Actors([opening()]))
        self.assertEqual([(r["previous_row_ordinal"], r["previous_value"], r["difference"]) for r in main.rows],
                         [(None, None, None)] * 3 + [(7, 2, -2), (10, 0, 1), (9, 1, -1), (11, 1, 0),
                          (None, None, None), (15, 0.25, None), (None, None, None), (17, True, None)])
        self.assertIsNone(main.rows[0]["previous_value"])
        self.assertEqual(main.rows[3]["raw_bits_hex"], "00000000")
        wall = reader(path=WALL)
        anon = History([sample(1, BARE, val=0, decoder=wall), sample(3, BARE, val=1, decoder=wall)],
                       Actors([opening(WALL)]))
        self.assertIsNone(anon.rows[1]["difference"])
        self.assertEqual(anon.rows[1]["anonymous_word"], 1)

    def test_corruption_of_handle_component_and_actor_each_breaks_carry(self):
        for changes in (dict(handle=12), dict(obj=24), dict(actor_net_guid=28), dict(group_path=AIM),
                        dict(compatible_checksum=0), dict(value_i64=9)):
            rows = [sample(8), sample(14, **changes), sample(20, val=0), sample(21, val=2)]
            main = History(rows, Actors([opening()]))
            self.assertNotEqual(main.rows[1]["status"], "decoded")
            self.assertIsNone(main.rows[1]["previous_row_ordinal"])
            self.assertIsNone(main.rows[2]["difference"])
            self.assertEqual(main.rows[3]["difference"], 2)
            q, gaps = compare(rows[:2], [saved(30)])
            self.assertEqual((q[0]["status"], gaps), ("resource_snapshot_extra", []))
            self.assertEqual(compare(rows[:2], [])[1], [])

    def test_main_order_or_population_mix_fails(self):
        for bad in (sample(8), sample(7), sample(9, t=109), sample(9, p=9), dict(saved(9), packet_id=14)):
            with self.assertRaisesRegex(WireError, "resource_order"):
                History([sample(8), bad], Actors([opening()]))

    def test_prior_handle_never_sees_later_rows_or_carries_across_a_barrier(self):
        rows = [sample(1, COOL, 2, 40.), sample(2, COOL, 3, 301.), sample(3, COOL, 2, 10., obj=30),
                sample(4, COOL, 3, 341.), sample(5, COOL, 2, 5., value_f64=7.),
                sample(6, COOL, 3, 381.), sample(7, COOL, 2, 30.)]
        history = History(rows, Actors([opening()]))
        self.assertIsNone(history.prior(rows[0], 2))
        self.assertEqual(history.prior(rows[3], 2)["value"], 40.)
        self.assertEqual(history.prior(rows[3], 3)["value"], 301.)
        self.assertIsNone(history.prior(rows[5], 2))
        self.assertIsNone(history.prior(rows[5], 3))
        self.assertIsNone(history.prior(rows[5], 5))

    def test_strict_prior_survives_later_rejection_only_on_earlier_cutoff(self):
        rows = [sample(1), sample(2, val=0, t=120, value_i64=4), sample(3, val=1, t=121)]
        q, _ = compare(rows, [saved(1)])
        self.assertTrue(q[0]["main"]["prior_equal"])
        self.assertIsNone(q[0]["main"]["through_equal"])
        q, _ = compare(rows, [saved(1, t=121)], t=121)
        self.assertIsNone(q[0]["main"]["prior_equal"])
        self.assertTrue(q[0]["main"]["through_equal"])
        q, _ = compare(rows, [saved(1, t=119)], t=119)
        self.assertTrue(q[0]["main"]["prior_equal"])
        self.assertTrue(q[0]["main"]["through_equal"])

    def test_checkpoint_controls_distinguish_prior_last_and_future(self):
        rows = [sample(10), sample(12, val=0, t=120), sample(15, val=2, t=120, p=11),
                sample(16, val=1, t=121, p=12)]
        q, gaps = compare(rows, [saved(1, val=2)])
        self.assertEqual(gaps, [])
        self.assertEqual(q[0]["status"], "decoded")
        self.assertEqual(q[0]["main"], dict(prior_row_ordinal=10, prior_equal=False, rows_at_time=2,
                                           through_row_ordinal=15, through_equal=True))
        q, _ = compare(rows, [saved(1, val=1)])
        self.assertEqual(q[0]["status"], "resource_snapshot_bits")
        self.assertEqual(q[0]["raw_bits_hex"], "01000000")
        self.assertTrue(q[0]["main"]["prior_equal"])
        self.assertFalse(q[0]["main"]["through_equal"])
        q, _ = compare(rows[1:], [saved(1, val=2)])
        self.assertIsNone(q[0]["main"]["prior_equal"])
        q, _ = compare(rows[3:], [saved(1)])
        self.assertEqual(q[0]["status"], "resource_snapshot_extra")

    def test_negative_zero_uses_wire_bits(self):
        q, _ = compare([sample(2, COOL, 3, -0.0)], [saved(3, COOL, 3, 0.0)])
        self.assertEqual(q[0]["status"], "resource_snapshot_bits")
        q, _ = compare([sample(4)], [dict(saved(7), bit_count=31)])
        self.assertEqual(q[0]["status"], "resource_snapshot_bits")

    def test_completeness_is_scoped_to_actors_present_and_already_written(self):
        rows = [sample(4, val=0), sample(8, h=5, val=1, t=120), sample(9, h=7, t=121)]
        q, gaps = compare(rows, [saved(11, h=5)])
        self.assertEqual(q[0]["status"], "decoded")
        self.assertEqual(len(gaps), 1)
        self.assertEqual(gaps[0], dict(checkpoint_index=4, checkpoint_actor_ordinal=0, time_ms=120,
                                       actor_net_guid=20, object_net_guid=22, group_path=EQUIP, handle=2,
                                       through_row_ordinal=4, status="resource_snapshot_missing"))
        self.assertEqual(compare(rows, [], actor=[]), ([], []))
        self.assertEqual(compare(rows, [], actor=[dict(opening(), actor_net_guid=48)]), ([], []))

    def test_rejected_duplicate_actor_and_lifetime_conflicts_stay_visible(self):
        row, snap = sample(7), saved(8)
        q, gaps = compare([row], [snap, saved(12)])
        self.assertEqual([r["status"] for r in q], ["resource_snapshot_duplicate"] * 2)
        self.assertEqual(gaps, [])
        q, gaps = compare([row], [saved(8, value_i64=0)])
        self.assertNotEqual(q[0]["status"], "decoded")
        self.assertIsNone(q[0]["main"])
        self.assertEqual(gaps, [])
        for actors in ([opening(), opening()], [opening(), dict(opening(), event="close", time_ms=119)]):
            q, _ = compare([row], [snap], main=actors)
            self.assertEqual(q[0]["status"], "resource_snapshot_actor")
        for actors in ([], [opening()], [dict(opening(WALL), time_ms=120)], [opening(), opening()]):
            q, _ = compare([row], [snap], actor=actors)
            self.assertEqual(q[0]["status"], "resource_snapshot_actor")
        q, _ = compare([row], [dict(snap, component_path="wrong")])
        self.assertEqual(q[0]["status"], "resource_snapshot_actor")
        q, _ = compare([row], [dict(snap, checkpoint_index=5)])
        self.assertEqual(q[0]["status"], "resource_snapshot_actor")
        q, _ = compare([row], [snap], main=[opening(), dict(opening(), event="close", time_ms=120)])
        self.assertEqual(q[0]["status"], "decoded")
        q, _ = compare([row], [saved(8, path=WALL)], actor=[dict(opening(WALL), time_ms=120)])
        self.assertEqual(q[0]["status"], "resource_snapshot_actor")
        q, _ = compare([row], [snap], actor=[dict(opening(), time_ms=120)]*2)
        self.assertEqual(q[0]["status"], "resource_snapshot_actor")
