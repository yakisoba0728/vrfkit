"""Synthetic rays isolate the view, range, flight and decoy terms."""
from __future__ import annotations

import math
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import blind_geometry as bg
from blind_fixtures import MODERN, PREFIX

OLD = PREFIX + "11.07"
BASE = dict(pos_x=0., pos_y=0., pos_z=0., pitch=0., yaw=0.)
PHOENIX = "BlindConfig_Phoenix_E_Flash_C"
STEALTH = "BlindConfig_Stealth_Q_Flash_C"
DECOY = "BlindConfig_Stealth_4_Flash_C"
GUIDE = "BlindConfig_Guide_E_Flash_C"


def ray(h=0., v=0., d=1500., z=76.):
    a, b = math.radians(h), math.radians(v)
    return (d * math.cos(a) * math.cos(b), d * math.sin(a) * math.cos(b), z + d * math.sin(b))


def shot(point, *, name=PHOENIX, release=MODERN, age=None, heading=None, pose=76., prev=BASE, current=BASE):
    profile = bg.profile(name, release, age_ms=age, heading=heading)
    return bg.view(profile, point, pose, prev, current)


class ViewTests(unittest.TestCase):
    def test_caps_and_supported_builds(self):
        for label, early, modern in (("Phoenix_E", 1.5, 1.5), ("Stealth_Q", 1.75, 1.5),
                                     ("Breach_Q", 2., 2.25), ("Nox", 2.25, 2.)):
            name = f"BlindConfig_{label}_Flash_C"
            for release, value in ((OLD, early), (MODERN, modern)):
                self.assertEqual(shot(ray(), name=name, release=release)["duration_s"], value)
        for release, label, cap in (("13.11", "Paprika_Q", 1.5), ("11.08", "Grenadier", 2.25)):
            name = f"BlindConfig_{label}_Flash_C"
            self.assertEqual(shot(ray(), name=name, release=PREFIX + release)["duration_s"], cap)
            self.assertIsNone(shot(ray(), name=name, release=OLD))
        for name, build in (("unknown", MODERN), (PHOENIX, "13.05"), (PHOENIX, PREFIX+"12.10"),
                            (GUIDE, PREFIX+"13.09"), (DECOY, PREFIX+"12.05")):
            self.assertIsNone(shot(ray(), name=name, release=build, age=300, heading=0.))

    def test_angles_rear_and_compound(self):
        a = .02 + .38 / 4 + .6 / 8
        b = .02 + .24 / 4 + .74 / 8
        for h, v, expected in ((0, 0, 1.), (50, 34, 1.), (65, 0, a), (-65, 0, a), (0, 54.5, b),
                               (0, -54.5, b), (-65, -54.5, b), (80, 10, .02), (0, 75, .02), (180, 0, .02)):
            result = shot(ray(h, v))
            self.assertAlmostEqual(result["horizontal_degrees"], abs(h))
            self.assertAlmostEqual(result["vertical_degrees"], abs(v))
            self.assertAlmostEqual(result["view_factor"], expected)
            self.assertAlmostEqual(result["duration_s"], 1.5 * expected)
        for h, expected in ((65, .0675+.72/4+.2125/8), (90, .0675)):
            self.assertAlmostEqual(shot(ray(h), name=STEALTH, release=OLD)["view_factor"], expected)
        self.assertIsNone(shot(ray(20, 45), name=STEALTH, release=OLD))
        self.assertAlmostEqual(shot(ray(90, 45), name=STEALTH, release=OLD)["view_factor"], .0675)

    def test_rotation_interpolation_and_height(self):
        current = dict(BASE, pos_x=20., pos_y=40., pos_z=60., pitch=30., yaw=90.)
        prev = dict(BASE, pos_x=10., pos_y=20., pos_z=30., pitch=120., yaw=270.)
        eye = (13.5, 27., 98.5)
        point = (eye[0], eye[1]+math.sqrt(3)*1000., eye[2]+1000.)
        result = shot(point, pose=58., prev=prev, current=current)
        for actual, expected in zip(result["eye_cm"], eye, strict=True):
            self.assertAlmostEqual(actual, expected)
        self.assertAlmostEqual(result["horizontal_degrees"], 0.)
        self.assertAlmostEqual(result["vertical_degrees"], 0.)
        self.assertAlmostEqual(result["distance_cm"], 2000.)
        self.assertAlmostEqual(result["duration_s"], 1.35)
        diagonal = shot(ray(45, 60), current=dict(BASE, yaw=45., pitch=60.))
        self.assertAlmostEqual(diagonal["horizontal_degrees"], 0.)
        self.assertAlmostEqual(diagonal["vertical_degrees"], 0.)
        self.assertAlmostEqual(diagonal["facing_s"], 1.5)
        self.assertAlmostEqual(shot(ray(90, 0, 1000))["duration_s"], 1.5*.02*1.1)
        self.assertEqual(shot(ray(d=1.))["duration_s"], 1.5)
        self.assertAlmostEqual(shot(ray(d=7000.))["duration_s"], .15)
        for bad in (None, (0, 0, 76), (float("nan"), 0, 0), (0, 0, 1e22)):
            self.assertIsNone(shot(bad))
        self.assertIsNone(shot(ray(), pose=None))
        self.assertIsNone(shot(ray(), current=dict(BASE, pitch=float("inf"))))

    def test_flight_and_decoy_direction(self):
        # An open, close and handoff can occupy three packets in one ms.
        for age, cap in ((0, 1.), (300, 1.5), (600, 2.), (750, 2.25), (1200, 2.25)):
            result = shot(ray(), name=GUIDE, age=age)
            self.assertAlmostEqual(result["duration_s"], cap)
            self.assertAlmostEqual(result["full_flight_s"], 2.25)
        for age in (None, False, -100):
            self.assertIsNone(shot(ray(), name=GUIDE, age=age))
        point = ray(z=-24.)
        for release, cap in ((OLD, 3.), (MODERN, 2.)):
            result = shot(point, name=DECOY, release=release, heading=180.)
            self.assertAlmostEqual(result["duration_s"], cap)
            self.assertAlmostEqual(result["cone_degrees"], 0.)
            self.assertAlmostEqual(result["origin_cm"][2], 76.)
        self.assertIsNone(shot(point, name=DECOY))
        self.assertEqual(shot(point, name=DECOY, heading=0.)["duration_s"], 0.)
        lo, hi = map(math.radians, (25.5, 30.))
        mid = math.degrees(math.acos((math.cos(lo)+math.cos(hi)) / 2))
        for p, heading in ((point, 180.-mid), (ray(v=mid, z=-24.), 180.)):
            result = shot(p, name=DECOY, heading=heading)
            self.assertAlmostEqual(result["cone_degrees"], mid)
            self.assertAlmostEqual(result["cone_factor"], .25)
            self.assertAlmostEqual(result["duration_s"], .5)
            self.assertAlmostEqual(result["without_cone_s"], 2.)
