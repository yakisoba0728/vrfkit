"""Independent positions and velocities for the smoke comparisons."""
from __future__ import annotations

import math
import unittest

import test_smoke_fields as f
import smoke_geometry as geo
from wire_bits import WireError


def observation(i, ms, value=None):
    return dict(physical_row_ordinal=i, time_ms=ms, packet_id=i*3, value=value, status="decoded")


def movement(i=2, ms=200, *, tick=24):
    return dict(observation(i, ms), character_net_guid=10, timestamp=tick, pos_x=0., pos_y=0., pos_z=0.,
                vel_x=100., vel_y=200., vel_z=40., pitch=0., yaw=0.)


class SmokeGeometry(unittest.TestCase):
    def test_pose_reverses_from_prior_partial_height(self):
        at = observation(8, 500)
        flags = [observation(2, 25, True), observation(4, 383, False),
                 observation(6, 461, True), observation(8, 500, False), observation(10, 515, False)]
        self.assertEqual(geo.height([], at), dict(height_cm=76., last_held=None, last_hold_ordinal=None,
                                                pose_ticks=0., hold_writes=0))
        low = geo.height(flags, observation(3, 383))
        self.assertEqual(low["height_cm"], 58.)
        result = geo.height(flags, at)
        # Saturation at 35.2 ticks, then ten up and five back down.
        self.assertAlmostEqual(result["pose_ticks"], 30.2)
        self.assertAlmostEqual(result["height_cm"], 58 + 5*18/35.2)
        self.assertEqual(result["hold_writes"], 3)
        self.assertEqual(result["last_hold_ordinal"], 6)
        self.assertIs(result["last_held"], True)
        self.assertEqual(geo.height(flags, observation(11, 900))["height_cm"], 76.)
        for changes in ({"status": "bad"}, {"packet_id": 1000}, {"time_ms": 480}):
            self.assertIsNone(geo.height([flags[0], flags[1] | changes, *flags[2:]], at))

    def test_anchor_steps_and_charge_offset(self):
        for dist, base, n in ((800, .1, 0), (120, .015, 0), (8000, 1., 0),
                              (2418.749972432852, .1, 74), (778.125000372529, .1, -1),
                              (7978.125000372529, 1., -1), (141.874999627471, .015, 1)):
            z = geo.grid(dist)
            self.assertEqual((z["anchor"], z["steps"]), (base, n))
            self.assertLess(z["error_cm"], 1e-9)
            self.assertTrue(z["in_range"])
        self.assertFalse(geo.grid(97.5)["in_range"])
        self.assertFalse(geo.grid(8022.)["in_range"])
        for d in (math.inf, math.nan, -1, 1e15):
            with self.assertRaises(WireError):
                geo.grid(d)
        g = geo.grid(2418.749972432852)
        write = observation(15, 90, .1)
        diff = geo.charge(g, write)
        self.assertEqual(diff["row_ordinal"], 15)
        self.assertEqual(diff["step_difference"], 74)
        self.assertAlmostEqual(diff["difference_cm"], 1618.749972432852)
        self.assertAlmostEqual(diff["residual_cm"], 0.)
        for offset in (-2.5, 2.5):
            off_grid = geo.charge(geo.grid(2418.749972432852 + offset), write)
            self.assertEqual(off_grid["step_difference"], 74)
            self.assertAlmostEqual(off_grid["residual_cm"], offset)
        self.assertIsNone(geo.charge(g, None))
        self.assertIsNone(geo.charge(g, write | {"status": "bad"}))

    def test_moving_pose_and_quantized_coordinate_have_different_tolerances(self):
        flags = [observation(1, 0, True)]
        state = geo.height(flags, observation(4, 78))
        origin = (5, 2, -7)
        z = 69 - 10*18/35.2
        point = (645., 2., z + 480)
        r = geo.target(origin, point, state)
        self.assertEqual(r["eye"], (5, 2, z))
        self.assertEqual(r["source"], "effect_location")
        self.assertTrue(r["matches"])
        self.assertFalse(r["flag_only_matches"])
        self.assertEqual(r["direction"], (.8, 0., .6))
        self.assertEqual(r["tolerance_cm"], .002)
        coarse = (645.05, 2, z + 480)
        self.assertFalse(geo.target(origin, coarse, state)["matches"])
        estimate = geo.target(origin, coarse, state, from_spawn=True)
        self.assertEqual(estimate["source"], "zone_spawn")
        self.assertTrue(estimate["matches"])
        self.assertEqual(estimate["tolerance_cm"], .09)
        self.assertFalse(geo.target(origin, (645.2, 2, z + 480), state, from_spawn=True)["matches"])
        self.assertIsNone(geo.target(origin, origin, state))
        self.assertIsNone(geo.target(origin, (5, 2, z), state))
        self.assertIsNone(geo.target(origin, point, None))
        self.assertIsNone(geo.target(None, point, state))
        self.assertIsNone(geo.target(origin, None, state))
        self.assertFalse(geo.target(origin, (8026.875, 2., z), state)["matches"])
        # On release from a crouch the flag alone puts this point exactly
        # one step below the minimum, despite a near-zero grid residual.
        control = geo.target((0., 0., 0.), (0., 0., 174.125), {"height_cm": 58., "last_held": False})
        self.assertLess(control["flag_only_grid"]["error_cm"], .002)
        self.assertFalse(control["flag_only_matches"])

    def test_forward_lateral_and_vertical_velocity_have_different_weights(self):
        m = movement()
        self.assertEqual(geo.inheritance(m, None)["adjustment"], (100., 20., 30.))
        v = geo.inheritance(m | {"yaw": 90., "vel_z": -40.}, None)
        self.assertAlmostEqual(v["forward"], 200.)
        self.assertAlmostEqual(v["side"], -100.)
        for x, want in zip(v["adjustment"], (10., 200., -15.), strict=True):
            self.assertAlmostEqual(x, want)
        self.assertIsNone(v["height_sample_ordinal"])

    def test_adjacent_ramp_and_ineligible_samples(self):
        m = movement() | {"vel_z": 0.}
        prev = movement(1, 192, tick=23) | {"pos_x": -100/128, "pos_y": -200/128, "pos_z": -.5}
        self.assertEqual(geo.inheritance(m, prev)["adjustment"], (100., 20., 48.))
        self.assertEqual(geo.inheritance(m, prev)["height_sample_ordinal"], 1)
        self.assertEqual(geo.inheritance(movement(), prev)["vertical"], 40.)
        for delta in ({"character_net_guid": 20}, {"timestamp": 22}, {"time_ms": 174}, {"time_ms": 200},
                      {"packet_id": 6}, {"physical_row_ordinal": 2}, {"pos_y": -197/128}):
            r = geo.inheritance(m, prev | delta)
            self.assertEqual(r["vertical"], 0.)
            self.assertIsNone(r["height_sample_ordinal"])

    def test_projectile_velocity_and_controls(self):
        aim = dict(direction=(1., 0., 0.))
        m = movement() | {"yaw": 90.}
        expected = (6410., 200., 30.)
        for kind in (f.ITEM, f.MITEM):
            actual = expected if kind == f.MITEM else tuple(x * 3200 / math.hypot(*expected) for x in expected)
            r = geo.launch(kind, aim, actual, m, None)
            self.assertLess(r["angle_deg"], 1e-8)
            self.assertLess(r["velocity_error_cm_s"], 1e-6)
            self.assertAlmostEqual(r["view_to_target_deg"], 90.)
            self.assertGreater(r["unadjusted_angle_deg"], 1.)
            self.assertEqual(r["sample_ordinal"], 2)
        self.assertIsNone(geo.launch(f.ITEM, None, expected, m, None))
        self.assertIsNone(geo.launch(f.MITEM, aim, expected, None, None))
        self.assertIsNone(geo.launch(f.ITEM, aim, (0, 0, 0), m, None))
        self.assertIsNone(geo.launch(f.ZONE, aim, expected, m, None))
        zero = movement() | {"vel_x": -6400., "vel_y": 0., "vel_z": 0.}
        self.assertIsNone(geo.launch(f.ITEM, aim, expected, zero, None))

    def test_flight_and_descent_piece_boundaries(self):
        for ms, path, speed in ((0, 0, 3200), (500, 1600, 3200), (950, 3221.159375, 4303.2),
                                (1400, 5634.42, 6400), (1700, 7554.42, 6400)):
            d, v = geo.flight(f.MISSILE, ms)
            self.assertAlmostEqual(d, path)
            self.assertAlmostEqual(v, speed)
            self.assertAlmostEqual(geo.flight(f.MAGE, ms)[0], 6.4 * ms)
            self.assertEqual(geo.flight(f.MAGE, ms)[1], 6400.)
        for k, ms in ((f.MISSILE, -1), (f.MAGE, -1), (f.ZONE, 20)):
            with self.assertRaises(WireError):
                geo.flight(k, ms)
        for t, drop in ((0, 0.), (250, 0.), (750, 12.5), (1250, 80.), (1500, 136.71875), (2500, 386.71875)):
            self.assertAlmostEqual(geo.descent(t), drop)
