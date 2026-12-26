"""Independent ray, ambiguity, quantization, and airburst examples."""
from __future__ import annotations

import math
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import firing_geometry as geometry

X, Y = (1., 0., 0.), (0., -1., 0.)
ZERO = (0., 0., 0.)
GUN = "/Game/Equippables/Guns/Shotguns/PumpShotgun/"
NAME = "FXC_PumpShotgun_Alternate_Fire"
REGISTRY = {115: ("DmgType_PumpShotgun_C", 117), 117: (GUN + "DmgType_PumpShotgun", None)}


def play(i=500, *, t=90, a=20, w=60, ps=30, origin=ZERO, rays=(X,), air=False):
    state = "FiringStateAirBurst" if air else "FiringState"
    event = {"character_net_guid": a, "weapon_net_guid": w, "player_state_net_guid": ps,
             "attack_vectors": list(rays), "projectile_count": len(rays), "state_path": state,
             "weapon_class": GUN + "PumpShotgun.PumpShotgun_C"}
    return dict(first_row_ordinal=i, time_ms=t, firing=event, position=origin, container_package=GUN + NAME,
                container_path=NAME + "_C")


def hit(i=180, *, t=90, a=20, w=60, ps=30, origin=ZERO, direction=X, point=(100., 0., 0.), damage=115):
    data = dict(EventInstigatorPawn=a, EquippableUsed=w, DamagerPlayerState=ps, DamageOrigin=origin,
                DamageType=damage, DamageDirection=direction, DamageImpactLocation=point)
    return dict(first_row_ordinal=i, last_row_ordinal=i + 30, time_ms=t, parameters=data)


def compare(shot=None, damage=None, registry=REGISTRY):
    return geometry.Trajectories([shot or play()], registry).point(damage or hit())


class VectorTests(unittest.TestCase):
    def test_missing_or_nonfinite_axes_cannot_establish_a_match_or_a_ray(self):
        for bad in ((1., 0.), (1., 0., 0., 0.), (1., 0., math.nan), (1., 0., math.inf)):
            for quantized in (False, True):
                for position in range(3):
                    args = [ZERO, X, (100., 0., 0.)]
                    args[position] = bad
                    with self.subTest(bad=bad, position=position, quantized=quantized):
                        self.assertIsNone(geometry.interval(*args, quantized=quantized))
            with self.subTest(bad=bad):
                self.assertFalse(geometry._agrees(X, bad, 32767))
                self.assertFalse(geometry._agrees(bad, X, 32767))

    def test_saturated_direction_is_not_a_metric_ray(self):
        lower = -32768 / 32767
        for observed in ((lower, lower, 1.), (1., lower, 1.), (1., 1., 1.)):
            point = tuple(20 * x for x in observed)
            record = compare(damage=hit(direction=observed, point=point))
            self.assertTrue(record["saturated_direction"])
            self.assertFalse(record["zero_direction"])
            self.assertIsNone(record["damage_distance_cm"])
        self.assertFalse(compare()["saturated_direction"])
        self.assertFalse(compare(damage=hit(direction=(0., -1., 0.)))["saturated_direction"])
        self.assertFalse(compare(damage=hit(direction=(0., 0., 1.)))["saturated_direction"])

    def test_forward_cell_parallel_negative_boundary_and_behind(self):
        ray = geometry.interval
        self.assertEqual(ray(ZERO, X, (3., 0., 0.)), [2.5, 3.5])
        self.assertEqual(ray((.5, 2., 0.), Y, ZERO), [1.5, 2.5])
        self.assertIsNone(ray((.50000001, 2., 0.), Y, ZERO))
        self.assertEqual(ray(ZERO, Y, ZERO), [0., .5])
        self.assertIsNone(ray(ZERO, Y, (0., 2., 0.)))
        self.assertIsNone(ray(ZERO, ZERO, ZERO))
        self.assertIsNone(ray(ZERO, X, (100., 0., 1.)))
        self.assertIsNone(ray(ZERO, (.6, .8, 0.), (60., 82., 0.)))
        self.assertEqual(ray(ZERO, (.6, .8, 0.), (60., 80., 0.)), [79.5 / .8, 80.5 / .8])

    def test_normal_grid_errors_accumulate_with_range(self):
        ray = geometry.interval
        # A component rounded to zero can actually be as large as 1/65534.
        point = (33000., 1., 0.)
        self.assertIsNone(ray(ZERO, X, point))
        lo, hi = ray(ZERO, X, point, quantized=True)
        self.assertLess(lo, 33000.)
        self.assertGreater(hi, 33000.)
        self.assertIsNone(ray(ZERO, X, (32000., 1., 0.), quantized=True))
        self.assertIsNone(ray(ZERO, X, (33000., 0., -2.), quantized=True))
        self.assertIsNone(ray(ZERO, ZERO, point, quantized=True))

    def test_quantization_is_per_axis_not_an_angle_or_euclidean_tolerance(self):
        # Halfway on a parity boundary. Banker's rounding would choose zero.
        shot = play(origin=(.005, -.005, .004999))
        for origin in ((.01, -.01, 0.), (0., -.01, 0.), (.01, 0., 0.), (.01, -.01, .01)):
            q = compare(shot, hit(origin=origin))
            self.assertEqual(q["direct_count"], int(origin == (.01, -.01, 0.)))
            self.assertEqual(q["candidates"][0]["direction_indices"], [1])
        diag = math.sqrt(.5)
        shot = play(rays=((diag, -diag, 0.),))
        for expected, delta in ((1, 0), (0, -1), (0, 1)):
            v = ((23170 + delta) / 32767, -23170 / 32767, 0.)
            q = compare(shot, hit(direction=v, point=(48., -48., 0.)))
            self.assertEqual(q["direct_count"], expected)
            self.assertEqual(q["candidates"][0]["impact_intersections"][0]["index"], 1)
        self.assertEqual(compare(play(origin=(1e308, 0., 0.)))["direct_count"], 0)
        # The line crosses the impact, but there is no common origin.
        other = compare(play(origin=X))
        self.assertEqual(other["candidates"][0]["impact_intersections"], [])

    def test_impact_never_selects_a_match(self):
        shot = play(rays=(X, Y))
        match = compare(shot, hit(point=(0., -6., 0.)))
        self.assertEqual(match["direct_count"], 1)
        self.assertIsNone(match["damage_distance_cm"])
        item, = match["candidates"]
        self.assertEqual(item["direction_indices"], [1])
        self.assertEqual(item["impact_intersections"], [{"index": 2, "distance_cm": [5.5, 6.5]}])
        missing = compare(shot, hit(direction=ZERO, point=ZERO))
        self.assertTrue(missing["zero_direction"])
        self.assertFalse(missing["direct_count"])
        self.assertEqual(len(missing["candidates"][0]["impact_intersections"]), 2)

    def test_preserve_one_to_many_and_many_to_one(self):
        shot = play(rays=(Y, X))
        tracker = geometry.Trajectories([shot], {})
        for ordinal, distance in ((100, 90.), (150, 70.)):
            item = tracker.point(hit(ordinal, point=(distance, 0., 0.)))
            self.assertEqual(item["direct_count"], 1)
            self.assertTrue(item["candidates"][0]["damage_before_play"])
        tracker.point(hit(610, direction=Y, point=ZERO))
        inverse = tracker.shot(shot)
        self.assertEqual(inverse["candidate_damage_row_ordinals"], [100, 150, 610])
        self.assertEqual(inverse["projectiles"][1], {"index": 2, "direct": [
            {"damage_row_ordinal": 100, "unique": True}, {"damage_row_ordinal": 150, "unique": True}]})
        duplicate = play(200, rays=(X, X))
        tracker = geometry.Trajectories([shot, duplicate], {})
        data = tracker.point(hit())
        self.assertEqual(data["direct_count"], 3)
        self.assertEqual([c["damage_before_play"] for c in data["candidates"]], [True, False])
        self.assertEqual(data["candidates"][1]["direction_indices"], [1, 2])
        self.assertFalse(tracker.shot(shot)["projectiles"][1]["direct"][0]["unique"])

    def test_all_four_keys_and_shifted_controls(self):
        candidates = [play(), play(501, t=91), play(502, w=70), play(503, ps=32),
                      play(504, a=50), play(505, a=50, rays=(Y,)), play(506, t=2090),
                      play(507, t=2090, origin=X), play(508, t=2090, w=80)]
        q = geometry.Trajectories(candidates, {}).point(hit())
        self.assertEqual([p["shot_row_ordinal"] for p in q["candidates"]], [500])
        self.assertEqual(q["plus_2s"], {"count": 2, "direct_matches": [506]})
        self.assertEqual(q["other_shooter"], {"count": 2, "direct_matches": [504]})
        self.assertEqual(compare(play(t=91))["candidates"], [])

    def test_alternate_launch_then_multiple_separate_damage_directions(self):
        shot = play(air=True)
        tracker = geometry.Trajectories([shot], REGISTRY)
        for idx, delta in enumerate((-1, 1)):
            data = hit(100 + idx * 40, origin=(750., 0., 0.), direction=(1., delta / 32767, 0.), point=(950., 0., 0.))
            found = tracker.point(data)
            self.assertEqual((found["direct_count"], found["airburst_count"]), (0, 1))
            self.assertEqual(found["candidates"][0]["airburst"],
                             {"distance_cm": 750., "origin_agrees": True, "damage_type_agrees": True})
            self.assertIsNotNone(found["damage_distance_cm"])
        inverse = tracker.shot(shot)
        self.assertEqual(inverse["projectiles"], [{"index": 1, "direct": []}])
        self.assertEqual([v["damage_row_ordinal"] for v in inverse["airburst"]], [100, 140])
        self.assertTrue(all(v["unique"] for v in inverse["airburst"]))
        for x in (749.99, 750.01):
            self.assertEqual(compare(shot, hit(origin=(x, 0., 0.)))["airburst_count"], 0)
        # The same state may also hit before the split.
        self.assertEqual(compare(shot)["direct_count"], 1)

    def test_airburst_scope_and_independent_type_test(self):
        base = play(air=True, rays=(Y,), origin=(8., 3., 20.))
        damage = hit(origin=(8., -747., 20.))
        self.assertEqual(compare(base, damage)["airburst_count"], 1)
        for skin in ("Alternate_Motorbike_Fire_Lv3_v1", "LostTechnologyAlternate_Fire", "Rogue_Alternate_Fire_Lv2_v3"):
            stem = "FXC_PumpShotgun_" + skin
            variant = dict(base, container_path=stem + "_C", container_package=GUN + "Variant/FXC/" + stem)
            self.assertEqual(compare(variant, damage)["airburst_count"], 1)
        for stem in ("FXC_PumpShotgun_Fire", "FXC_Pistol_Alternate_Fire"):
            variant = dict(base, container_path=stem + "_C", container_package=GUN + stem)
            self.assertEqual(compare(variant, damage)["airburst_count"], 0)
        for key, value in (("state_path", "FiringState"), ("projectile_count", 2), ("weapon_class", "other"),
                           ("container_path", "other"), ("container_package", "other")):
            changed = play(air=True)
            (changed if key.startswith("container") else changed["firing"])[key] = value
            self.assertIsNone(compare(changed, damage)["candidates"][0]["airburst"])
        for registry in ({}, {**REGISTRY, 117: (GUN + "Wrong", None)}, {**REGISTRY, 115: ("Other_C", 117)}):
            observation = compare(base, damage, registry)
            self.assertEqual(observation["airburst_count"], 1)
            self.assertFalse(observation["candidates"][0]["airburst"]["damage_type_agrees"])


if __name__ == "__main__":
    unittest.main()
