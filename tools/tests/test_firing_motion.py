"""Synthetic packet brackets and an independent shifted movement control."""
import math
import unittest
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

import support  # Puts tools/ on sys.path.
from firing_motion import Motion, _forward


def sample(actor=20, pk=8, ms=98, tick=770, loc=(1., 2., 3.), yaw=0., pitch=0.):
    return dict(character_net_guid=actor, packet_id=pk, time_ms=ms, timestamp=tick,
                pos_x=loc[0], pos_y=loc[1], pos_z=loc[2], yaw=yaw, pitch=pitch, vel_x=0., vel_y=0., vel_z=0.)


def records():
    return [sample(80, 1, 20, 101), sample(), sample(80, 9, 99, 770), sample(80, 11, 105, 771),
            sample(pk=12, ms=106, tick=771, loc=(4., 6., 4.), pitch=90.),
            sample(pk=200, ms=2099, tick=31, yaw=180.), sample(80, 201, 2100, 500),
            sample(pk=205, ms=2101, tick=32)]


def read(rows=None):
    return Motion(pa.Table.from_pylist(records() if rows is None else rows))


def play(**opts):
    return dict(time_ms=100, packet_id=10, movement_time=.09375, position=(4., 6., 79.),
                rotation=(0., 0., 0.), firing={"character_net_guid": 20}) | opts


def damage(source=20, target=80, seconds=771 / 128.):
    return dict(time_ms=100, packet_id=10, actor_net_guid=target,
                parameters={"NetTimestamp": seconds, "EventInstigatorPawn": source,
                            "DamageOrigin": (4., 6., 79.), "DamageImpactLocation": (1., 2., 95.)})


class MovementTests(support.TempDirTestCase):
    def test_coercive_keys_cannot_shadow_a_shifted_control(self):
        index = read()
        for actor, at in ((20., 2100), (20, 2100.), (20, True), (2**32 + 20, 2100)):
            with self.subTest(actor=actor, at=at):
                self.assertIsNone(index.control(actor, at))

    def test_sparse_index_keeps_both_participants_packet_ties_and_shifted_control(self):
        source = records()
        source[0]["character_net_guid"] = 60
        for i in (None, 1, 4, 5):
            rows = source if i is None else [*source[:i], source[i], *source[i:]]
            root = self.tmp()
            pq.write_table(pa.Table.from_pylist(rows), root / "movement.parquet", row_group_size=2)
            full = Motion.read(root)
            with self.subTest(duplicate=i), mock.patch.object(Motion, "BATCH_SIZE", 2):
                sparse = Motion.for_events(root, [play()], [damage(), damage(source=0)])
                self.assertNotIn(60, sparse.data["character_net_guid"])
                self.assertEqual(sparse.shot(play()), full.shot(play()))
                self.assertEqual(sparse.point(damage()), full.point(damage()))
                self.assertEqual(sparse.point(damage(source=0)), full.point(damage(source=0)))
        unordered = [*source, source[1]]
        pq.write_table(pa.Table.from_pylist(unordered), root / "movement.parquet")
        full = Motion.read(root)
        self.assertEqual(Motion.for_events(root, [play()], []).shot(play()), full.shot(play()))

    def test_shifted_control_queried_even_across_a_long_idle_interval(self):
        source = [sample(pk=i, ms=i * 10, tick=i) for i in range(1, 250)]
        root = self.tmp()
        pq.write_table(pa.Table.from_pylist(source), root / "movement.parquet", row_group_size=5)
        sparse = Motion.for_events(root, [play()], [])
        self.assertLess(len(sparse.order), 30)
        self.assertEqual(sparse.shot(play())["plus_2s"]["movement_row_ordinal"], 209)

    def test_packet_order_and_both_clocks(self):
        status = read().shot(play())
        self.assertEqual(status["replay_minus_start_ms"], 6.25)
        pre, post = status["previous"], status["next"]
        self.assertEqual((pre["movement_row_ordinal"], post["movement_row_ordinal"]), (1, 4))
        self.assertEqual((pre["horizontal_cm"], pre["height_cm"], pre["view_error_degrees"]), (5., 76., 0.))
        self.assertEqual((post["horizontal_cm"], post["height_cm"], post["view_error_degrees"]), (0., 75., 90.))
        self.assertEqual((pre["timestamp"], post["timestamp"]), (770, 771))
        self.assertEqual((pre["time_ms"], post["time_ms"]), (98, 106))
        self.assertEqual((pre["packet_id"], post["packet_id"]), (8, 12))
        later = status["plus_2s"]
        self.assertEqual((later["movement_row_ordinal"], later["time_ms"], later["view_error_degrees"]), (5, 2099, 180.))

    def test_pitch_yaw_wrap_and_roll_does_not_change_forward(self):
        self.assertAlmostEqual(_forward(90., 15.)[2], 1.)
        self.assertAlmostEqual(_forward(0., 90.)[1], 1.)
        self.assertAlmostEqual(read().shot(play(rotation=(90., 0., 0.)))["next"]["view_error_degrees"], 0.)
        for pitch, yaw, error in ((-1., 0., 1.), (0., 359., 1.), (90., 179., 90.), (30., 90., 90.)):
            result = read().shot(play(rotation=(pitch, yaw, 170.)))
            self.assertAlmostEqual(result["previous"]["view_error_degrees"], error, places=10)

    def test_control_rejects_other_actors_duplicates_future_stale_and_nonfinite(self):
        src = records()
        index = read(src)
        for a, ms in ((12, 100), (20, 10), (20, 2000), (20, 1980), (90, 2100), (20, -1), (20, 1 << 32)):
            self.assertIsNone(index.control(a, ms))
        self.assertEqual(index.control(20, 2126)["physical_row_ordinal"], 7)
        self.assertIsNone(index.control(20, 2127))
        self.assertIsNone(read([sample(ms=(1 << 32) - 1)]).control(20, (1 << 32) + 1))
        self.assertIsNone(read(src + [src[5]]).shot(play())["plus_2s"])
        self.assertIsNone(read([sample(pitch=math.inf)]).control(20, 98))
        self.assertIsNone(read(src[:2]).shot(play())["next"])
        # Physical order is not time order.
        data = [sample(pk=52, ms=2099), sample(pk=51, ms=2095), sample(pk=44, ms=2200)]
        self.assertEqual(read(data).control(20, 2100)["physical_row_ordinal"], 0)

    def test_damage_against_each_actor_no_assignment_from_a_clock(self):
        index = read()
        point = index.point(damage())
        a, b = point["shooter"], point["target"]
        self.assertEqual((a["previous"]["movement_row_ordinal"], b["previous"]["movement_row_ordinal"]), (1, 2))
        self.assertEqual((a["previous"]["height_cm"], b["previous"]["height_cm"]), (76., 92.))
        for item in (a, b):
            self.assertEqual((item["previous"]["damage_minus_sample_ticks"],
                              item["next"]["damage_minus_sample_ticks"]), (1., 0.))
        self.assertIsNone(index.point(damage(source=0))["shooter"])
        self.assertIsNone(index.point(damage(target=82))["target"])
        self.assertIsNone(index.point(damage(seconds=-1.))["target"]["previous"]["damage_minus_sample_ticks"])
        self.assertEqual(index.point(damage(seconds=0.))["shooter"]["previous"]["damage_minus_sample_ticks"], -770.)

    def test_integer_coordinate_contract_and_exact_widths_are_inherited(self):
        with self.assertRaisesRegex(ValueError, "time_ms"):
            read([sample(ms=98.5)])
        table = pa.Table.from_pylist(records())
        for name, kind in (("character_net_guid", pa.uint32()), ("packet_id", pa.uint8()),
                           ("time_ms", pa.int16()), ("timestamp", pa.uint64())):
            index = table.schema.get_field_index(name)
            table = table.set_column(index, name, table[name].cast(kind))
        self.assertEqual(Motion(table).shot(play()), read().shot(play()))

    def test_nonconsecutive_ticks_and_pooled_packets_do_not_bracket(self):
        for key, value in (("timestamp", 772), ("packet_id", 10), ("time_ms", 127), ("pitch", math.nan)):
            src = records()
            src[4][key] = value
            status = read(src).shot(play())
            self.assertIsNone(status["previous"])
            self.assertIsNone(status["next"])
            self.assertIsNotNone(status["plus_2s"])
        for i in (1, 4):
            src = records()
            src.insert(i, src[i])
            self.assertIsNone(read(src).shot(play())["previous"])


if __name__ == "__main__":
    unittest.main()
