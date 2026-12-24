"""Compare placements to already paired zones without retiming or filling a missing cast."""
from __future__ import annotations

from types import SimpleNamespace
import unittest

import test_smoke_fields as f
from test_smoke_geometry import movement
from test_smoke_links import charge
from test_smoke_stream import trace
from smoke_aim import Aim, _integral

ORIGIN = (200., 0., 34.)
POINT = (1000., 0., 110.)


def placement(j, t, points):
    return dict(time_ms=t, parent_row_ordinal=j, cast_location=ORIGIN,
                effect_locations=[{"row_ordinal": j-i-1, "point": p} for i, p in enumerate(points)])


def sequence():
    return [dict(physical_row_ordinal=i, actor_net_guid=20, component="EquippableStateMachine",
                 seconds=t, state=label) for i, t, label in (
                     (2, 0., "EquipDelayState"), (4, 1., "RespondToEventState_IncreasingCharge"),
                     (6, 1.125, "RespondToEventState_DecreasingCharge"), (8, 1.1875, "RespondToEventState_StartCast"),
                     (10, 2., "UnequipDelayState"))]


def release():
    return dict(physical_row_ordinal=10, class_path=f.ITEM, actor_net_guid=20, character_net_guid=10,
                time_ms=200, packet_id=9, zone_net_guid=40, projectile_net_guid=30, cast_index=0,
                charge_row_ordinal=7, equip_row_ordinal=2, pose=dict(height_cm=76., last_held=False))


def comparison(points=None, extras=None, *, data=None):
    states = sequence()
    states.insert(3, states[3] | {"component": "TargetingToggle_StateMachine", "seconds": None})
    machine = SimpleNamespace(states=states, charges={20: [charge(7, 180, .1), charge(11, 200, .2)]})
    projects = {30: dict(first_velocity=(3200., 0., 0.))}
    zone = dict(actor_net_guid=40, class_path=f.ZONE, time_ms=1800, spawn=POINT)
    zones = {40: zone}
    zones.update(extras or {})
    flights = SimpleNamespace(zones=zones, projectiles=projects)
    if points is None:
        points = [placement(17, 200, [ORIGIN]), placement(22, 1700, []), placement(38, 2010, [POINT]),
                  placement(55, 3200, [POINT])]
    casts = SimpleNamespace(casts={0: dict(cast_index=0, values={"cast_location": ORIGIN})},
                            placements={0: points})
    if data is None:
        first = movement(1, 192, tick=12)
        current = movement(2, 200, tick=13) | dict(pos_x=200., pos_z=34., vel_y=0., vel_z=0.)
        shifted = movement(3, 2200, tick=269) | dict(yaw=180.)
        data = trace(first, current, shifted)
    return Aim(machine, flights, casts, data)


class AimTests(unittest.TestCase):
    def test_later_updates_and_competing_zone_spawns(self):
        extras = {41: dict(actor_net_guid=41, class_path=f.WORLD, time_ms=2000, spawn=POINT),
                  42: dict(actor_net_guid=42, class_path=f.ZONE, time_ms=199, spawn=POINT),
                  43: dict(actor_net_guid=43, class_path=f.ZONE, time_ms=5200, spawn=POINT),
                  44: dict(actor_net_guid=44, class_path=f.ZONE, time_ms=5201, spawn=POINT),
                  45: dict(actor_net_guid=45, class_path=f.ZONE, time_ms=10200, spawn=POINT),
                  46: dict(actor_net_guid=46, class_path=f.ZONE, time_ms=10201, spawn=POINT)}
        q = comparison(extras=extras).compare(release())
        self.assertEqual((q["release_row"], q["cast_index"]), (10, 0))
        self.assertEqual((q["first_match_parent"], q["first_match_lag_ms"]), (38, 1810))
        self.assertTrue(q["final_point_matches"])
        early, empty, first, last = q["placements"]
        self.assertTrue(early["points"][0]["at_origin"])
        self.assertEqual(empty["points"], [])
        self.assertEqual((first["after_open_ms"], last["after_open_ms"]), (210, 1400))
        self.assertEqual((first["points"][0]["row_ordinal"], last["points"][0]["row_ordinal"]), (37, 54))
        p, = first["points"]
        self.assertEqual(p["zones"], [40, 43])
        self.assertEqual(p["shifted_zones"], [44, 45])
        self.assertEqual(p["rounded"], POINT)
        self.assertFalse(p["at_origin"])
        self.assertTrue(p["matches_linked_zone"])
        self.assertEqual(q["target"]["source"], "effect_location")
        self.assertTrue(q["target"]["matches"])
        self.assertAlmostEqual(q["prior_charge"]["difference_cm"], 0.)
        self.assertEqual([z["row_ordinal"] for z in q["same_ms_charges"]], [11])
        self.assertAlmostEqual(q["same_ms_charges"][0]["difference_cm"], -800.)
        interval = q["clock_estimate"]
        self.assertEqual([z["signed_ticks"] for z in interval["runs"]], [16, -8])
        self.assertAlmostEqual(interval["error_cm"], 174.99999701976776)
        now, shifted = q["observed"], q["shifted"]
        self.assertEqual((now["candidate_rows"], shifted["candidate_rows"]), ([1], [2]))
        self.assertEqual(now["previous"]["physical_row_ordinal"], 0)
        self.assertEqual(now["distance_from_cast_cm"], 0.)
        self.assertEqual(now["prediction"]["angle_deg"], 0.)
        self.assertGreater(shifted["prediction"]["angle_deg"], .01)

    def test_first_match_survives_a_clear_or_different_final_target(self):
        pt = (999.96, 0., 110.)
        q = comparison([placement(30, 1700, [pt]), placement(41, 2000, [ORIGIN])]).compare(release())
        self.assertEqual(q["target"]["point"], pt)
        self.assertEqual(q["target"]["source"], "effect_location")
        self.assertFalse(q["target"]["matches"])
        self.assertEqual(q["placements"][0]["after_open_ms"], -100)
        self.assertFalse(q["final_point_matches"])
        self.assertEqual(q["first_match_parent"], 30)
        v = comparison([placement(30, 1700, [pt]), placement(41, 2000, [])]).compare(release())
        self.assertFalse(v["final_point_matches"])
        self.assertEqual(v["first_match_parent"], 30)

    def test_rounded_collision_or_missing_point_uses_only_spawn_precision(self):
        p = (999.96, 0., 110.)
        for frames in ([], [placement(30, 1700, [ORIGIN])], [placement(30, 1700, [p, POINT])],
                       [placement(30, 1700, [p]), placement(40, 2300, [POINT])]):
            v = comparison(frames).compare(release())
            self.assertEqual(v["target"]["source"], "zone_spawn")
            self.assertEqual(v["target"]["point"], POINT)
            self.assertTrue(v["target"]["matches"])

    def test_unobserved_launch_or_placement(self):
        for item in (dict(cast_index=None), dict(pose=None), dict(zone_net_guid=None)):
            q = comparison().compare(release() | item)
            self.assertIsNone(q["target"])
            self.assertIsNone(q["observed"]["prediction"])
            self.assertIsNone(q["prior_charge"])
        q = comparison().compare(release() | {"cast_index": None})
        self.assertEqual(q["placements"], [])
        self.assertIsNone(q["observed"]["distance_from_cast_cm"])
        self.assertIsNone(q["first_match_parent"])
        self.assertIsNone(q["first_match_lag_ms"])
        z = comparison().compare(release() | {"zone_net_guid": None})
        self.assertFalse(z["final_point_matches"])
        self.assertEqual(z["placements"][-1]["points"][0]["zones"], [40])
        q = comparison(data=trace(movement(), movement())).compare(release())
        self.assertEqual(q["observed"]["candidate_rows"], [0, 1])
        self.assertIsNone(q["observed"]["prediction"])
        self.assertIsNone(q["shifted"]["sample"])
        q = comparison().compare(release() | {"projectile_net_guid": None})
        self.assertIsNone(q["observed"]["prediction"])

    def test_clock_integral_saturates_and_requires_both_ends(self):
        x = sequence()
        q = release()
        for data in (x[1:], x[:-1], [x[0], x[2], x[1], x[-1]], [x[0], x[1] | {"seconds": None}, x[-1]]):
            self.assertIsNone(_integral(data, 2, q))
        self.assertIsNone(_integral(x, None, q))
        self.assertEqual(_integral([x[0], x[1], x[-1] | {"seconds": 7.}], 2, q)["estimated_charge"], 1.)
        self.assertEqual(_integral([x[0], x[2], x[-1]], 2, q)["estimated_charge"], .015)
