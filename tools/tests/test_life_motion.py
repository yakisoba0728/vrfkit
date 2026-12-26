"""Adjacent movement checks stay on the reset's own actor and packet."""
from __future__ import annotations

import math

import pyarrow as pa
import pyarrow.parquet as pq

import support
from life_motion import Motion
from wire_bits import WireError


def reset(ms=500, guid=80, yaw=1.0):
    return dict(time_ms=ms, packet_id=30, target={"character_net_guid": guid},
                translation=(30., 20., -4.), yaw_degrees=yaw)


def sample(ms, pkt, guid=80, yaw=1., pos=(30., 20., -4.)):
    return dict(time_ms=ms, packet_id=pkt, character_net_guid=guid, yaw=yaw,
                pos_x=pos[0], pos_y=pos[1], pos_z=pos[2], timestamp=31)


class ResetMotion(support.TempDirTestCase):
    def test_physical_selection_wrapping_controls_and_positions(self):
        rows = [sample(50, 2), sample(420, 8), sample(500, 28, yaw=358.), sample(500, 31, 90),
                sample(500, 32, yaw=359., pos=(33., 16., -1.5)), sample(508, 33), sample(520, 34, 90),
                sample(981, 70)]
        self.assertEqual(self.read([], rows).by_actor, {})
        motion = self.read([reset()], rows)
        point = motion.compare(reset())
        self.assertEqual(point["following"]["movement_row_ordinal"], 4)
        self.assertEqual(point["previous"]["movement_row_ordinal"], 2)
        self.assertEqual(point["previous"]["yaw_error_degrees"], 3.)
        self.assertEqual(point["following"]["yaw_error_degrees"], 2.)
        self.assertEqual(point["following"]["opposite_sign_error_degrees"], 0.)
        self.assertEqual(point["following"]["half_yaw_error_degrees"], 1.5)
        self.assertEqual(point["following"]["horizontal_cm"], 5.)
        self.assertEqual(point["following"]["vertical_cm"], 2.5)
        self.assertIsNone(motion.compare(reset(guid=90))["following"])
        self.assertEqual(point["following"]["time_ms"], 500)

    def read(self, calls, rows):
        root = self.tmp()
        pq.write_table(pa.Table.from_pylist(rows), root / "movement.parquet", row_group_size=2)
        return Motion.read(root, calls)

    def test_boundary_clocks_and_actor_isolation(self):
        for t, before, after in ((389, False, False), (390, True, False), (500, False, True),
                                 (980, False, True), (981, False, False)):
            q = reset()
            rows = [sample(t, 30), sample(t, 30, 82), sample(t, 30, 78)]
            seen = self.read([q], rows).compare(q)
            self.assertEqual(bool(seen["previous"]), before)
            self.assertEqual(bool(seen["following"]), after)
        for t in (0, 2**32-1):
            q = reset(ms=t)
            rows = [sample(t, 30), sample(2**32-1-t, 30)]
            seen = self.read([q], rows).compare(q)
            self.assertEqual(seen["following"]["time_ms"], t)
            self.assertIsNone(seen["previous"])

    def test_do_not_skip_invalid_earlier_movement(self):
        for rows, reason in (([sample(511, 32), sample(510, 35)], "life_motion_order"),
                             ([sample(512, 31, yaw=math.nan), sample(530, 32)], "life_motion_value"),
                             ([sample(511, 32), sample(515, 27)], "life_motion_order"),
                             ([sample(511, 32, pos=(0., math.inf, 0.))], "life_motion_value")):
            with self.assert_parquet_error(WireError, reason):
                self.read([reset()], rows).compare(reset())

    def test_nullable_or_boolean_pose_is_not_a_reset_match(self):
        for name in ("pos_x", "pos_y", "pos_z", "yaw"):
            for value in (True, "1", None):
                row = sample(500, 30) | {name: value}
                with self.subTest(column=name, value=value), self.assert_parquet_error(WireError, "life_motion_value"):
                    self.read([reset()], [row]).compare(reset())

    def test_malformed_movement_integers_are_rejected(self):
        cases = [("time_ms", 500.5), ("packet_id", -1), ("character_net_guid", 80.0),
                 ("timestamp", -1), ("timestamp", 2**32)]
        for column, value in cases:
            with self.subTest(column=column, value=value), self.assert_parquet_error(ValueError):
                self.read([reset()], [sample(500, 30) | {column: value}]).compare(reset())

    def test_previous_actor_does_not_hide_the_first_sample_for_the_next_one(self):
        calls = [reset(guid=78), reset(), reset(ms=2000)]
        motion = self.read(calls, [sample(400, 16), sample(510, 40), sample(1400, 100)])
        self.assertEqual([x[0] for x in motion.by_actor[80]], [400, 510])
        self.assertEqual(motion.compare(calls[1])["previous"]["time_ms"], 400)
