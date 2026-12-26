"""Movement clock and negative controls for reported force transitions."""
import math
import unittest

import pyarrow as pa

import support  # noqa: F401  (puts tools/ on sys.path)
from force_motion import ForceMotion


def movement(*, offset=0., steps=82):
    return [dict(character_net_guid=20, time_ms=500 + round((i - 10) * 1000 / 128), packet_id=2 * i + 1,
                 timestamp=118 + i, pos_x=1. + offset, pos_y=2., pos_z=4., yaw=13., vel_x=30., vel_y=40.,
                 vel_z=-480. if i < 10 else 0.) for i in range(steps)]


def query(i, kind="remove", code=1, stamp=1.):
    return {"actor_net_guid": 20, "packet_id": 2 * i + 2,
            "time_ms": 500 + round((i - 10) * 1000 / 128)}, {
            "kind": kind, "module_type": code, "net_timestamp": stamp, "source_location": (1., 2., 4.)}


def inspect(rows, at=74, *args):
    return ForceMotion(pa.Table.from_pylist(rows)).observation(*query(at, *args))


class MotionTests(unittest.TestCase):
    def test_unsigned_clocks_cross_the_sign_bit_but_never_wrap(self):
        rows = movement(steps=2)
        for name in ("timestamp", "time_ms"):
            for start, ok in ((2**31 - 1, True), (2**32 - 2, True), (2**32 - 1, False)):
                with self.subTest(clock=name, start=start):
                    pair = [row | {name: (start + i) % 2**32} for i, row in enumerate(rows)]
                    self.assertEqual(ForceMotion(pa.Table.from_pylist(pair)).edges.tolist(), [ok])

    def test_observed_landing_64_ticks_before_removal_and_simultaneous_relaunch(self):
        rows = movement()
        event = inspect(rows)
        self.assertEqual(event["previous"]["physical_row_ordinal"], 74)
        self.assertEqual(event["next"]["physical_row_ordinal"], 75)
        landing = event["landing"]
        self.assertEqual(landing["ticks_to_previous"], 64)
        self.assertEqual(landing["descending"]["physical_row_ordinal"], 9)
        self.assertEqual(landing["grounded"]["physical_row_ordinal"], 10)
        self.assertFalse(event["launch_at_previous"])
        self.assertTrue(event["same_time_as_previous"])
        rows[15]["vel_z"] = 660.
        early = inspect(rows, 15)
        self.assertTrue(early["launch_at_previous"])
        self.assertEqual(early["landing"]["ticks_to_previous"], 5)
        self.assertIsNone(inspect(rows, 9)["landing"])

    def test_wrong_actor_missing_tick_duplicate_packet_and_bad_numeric_data(self):
        for change in (dict(character_net_guid=24), dict(timestamp=500), dict(time_ms=1500),
                       dict(packet_id=150), dict(vel_z=float("nan"))):
            rows = movement()
            rows[75].update(change)
            with self.subTest(change=change):
                self.assertIsNone(inspect(rows))
        rows = movement()
        self.assertIsNone(inspect(rows + [dict(rows[75])]))
        for change in (dict(character_net_guid=24), dict(timestamp=33), dict(vel_z=-50.), dict(vel_z=float("nan"))):
            rows = movement()
            rows[9].update(change)
            self.assertIsNone(inspect(rows)["landing"])
        rows = movement(steps=100)
        self.assertIsNone(inspect(rows, 82)["landing"])
        rows[9]["vel_z"] = 0.
        self.assertEqual(inspect(rows)["landing"]["ticks_to_previous"], 65)

    def test_fractional_movement_time_uses_the_ceiling_tick_and_reported_source(self):
        rows = movement(offset=5.)
        for i in range(23, len(rows)):
            rows[i].update(vel_x=150., vel_y=200., vel_z=300.)
        event = inspect(rows, 10, "apply", 2, 1.1)
        self.assertAlmostEqual(event["stamp_minus_previous_ticks"], 12.8)
        self.assertAlmostEqual(event["stamp_minus_next_ticks"], 11.8)
        impulse = event["clock_crossing"]
        self.assertEqual(impulse["before"]["timestamp"], 140)
        self.assertEqual(impulse["after"]["timestamp"], 141)
        self.assertEqual(impulse["after"]["physical_row_ordinal"], 23)
        self.assertEqual(impulse["after"]["time_ms"] - rows[10]["time_ms"], 102)
        self.assertEqual(impulse["velocity_change"], [120., 160., 300.])
        self.assertAlmostEqual(impulse["velocity_change_cm_s"], math.sqrt(130000))
        self.assertAlmostEqual(impulse["source_xy_cosine"], .6)
        self.assertIsNone(inspect(rows, 10, "apply", 0, 1.1)["clock_crossing"])
        rows[10]["pos_x"] = 1.
        self.assertIsNone(inspect(rows, 10, "apply", 2, 1.1)["clock_crossing"]["source_xy_cosine"])

    def test_missing_or_ambiguous_crossing_stays_absent(self):
        for change in (dict(character_net_guid=24), dict(timestamp=501), dict(time_ms=2400),
                       dict(packet_id=43), dict(vel_z=float("inf"))):
            rows = movement()
            rows[22].update(change)
            with self.subTest(change=change):
                self.assertIsNone(inspect(rows, 10, "apply", 2, 1.1)["clock_crossing"])
        rows = movement()
        self.assertIsNone(inspect(rows, 10, "apply", 2, 2.)["clock_crossing"])
        self.assertIsNone(inspect(rows + [dict(rows[23])], 10, "apply", 2, 1.1)["clock_crossing"])

    def test_motion_witness_never_bridges_a_clock_reset_or_missing_middle_packet(self):
        for change in (dict(timestamp=0), dict(time_ms=2000), dict(packet_id=29),
                       dict(character_net_guid=24), dict(vel_x=float("inf"))):
            rows = movement()
            rows[15].update(change)
            with self.subTest(change=change):
                self.assertIsNone(inspect(rows, 74)["landing"])
                self.assertIsNone(inspect(rows, 10, "apply", 2, 1.1)["clock_crossing"])
        rows = movement()
        del rows[15]
        self.assertIsNone(inspect(rows, 74)["landing"])
        self.assertIsNone(inspect(rows, 10, "apply", 2, 1.1)["clock_crossing"])
