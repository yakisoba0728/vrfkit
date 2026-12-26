"""Tests of the coordinate fit and comparisons against independently sent distances."""
import math
import unittest

import numpy as np

import support  # noqa: F401  (puts tools/ on sys.path)
import patch_geometry as geo
from wire_bits import WireError


def point_item(x, y, pts, ds, *, edges=(), row=0, mean=0.):
    return dict(physical_row_ordinal=row, entry_index=0, item_index=0, item_id=1 + row,
                fields={"ConvexHullPoints": pts, "X": x, "Y": y, "TravelDistance": mean,
                        "ConvexHullTravelDistances": ds, "ExteriorSegments": list(edges)})


def square(x=0, y=0, offset=(0., 0.), size=160., turn=False, row=0):
    points = [(x, y), (x + 1, y), (x + 1, y + 1), (x, y + 1)]
    if turn:
        points = [(-b, a) for a, b in points]
    return point_item(x, y, [[a * size + offset[0], b * size + offset[1], 1.] for a, b in points],
                      [math.hypot(a, b) for a, b in points], row=row)


class GeometryTests(unittest.TestCase):
    def test_lattice_is_from_xy_only_and_a_tie_does_not_guess_an_origin(self):
        a = square(offset=(15.00047, -14.99982))
        a["fields"]["ConvexHullTravelDistances"] = []
        grid, cells = geo.compare([a], (0., 0.), 415.)
        self.assertEqual(grid["spacing"], 160)
        self.assertAlmostEqual(grid["origin_xy"][0], 15.00047)
        self.assertAlmostEqual(grid["origin_xy"][1], -14.99982)
        self.assertEqual(grid["quarter_turns"], 0)
        self.assertEqual(grid["origin_votes"], 4)
        self.assertEqual(grid["runner_up_votes"], 0)
        self.assertEqual(grid["rotation_scores"][0], 4)
        self.assertIsNone(cells[0]["mean_error"])
        self.assertIsNone(cells[0]["point_mean_f32"])
        self.assertIsNone(cells[0]["matches_point_mean_f32"])
        for v in cells[0]["vertices"]:
            self.assertTrue(v["in_named_square"])
            self.assertIsNone(v["path"])
        with self.assertRaises(WireError):
            geo.compare([a, square()], (0., 0.), 415.)

    def test_non_numeric_frame_components_never_vote_for_a_grid(self):
        for bad in (False, True, "0", None):
            for xy in ((bad, 0.), (0., bad)):
                with self.subTest(spawn=xy), self.assertRaisesRegex(WireError, "fragment_frame"):
                    geo.compare([square()], xy, 415.)
            with self.subTest(radius=bad), self.assertRaisesRegex(WireError, "fragment_frame"):
                geo.compare([square()], (0., 0.), bad)
            if bad is not None:
                with self.subTest(yaw=bad), self.assertRaisesRegex(WireError, "fragment_frame"):
                    geo.compare([square()], (0., 0.), 415., yaw=bad)

    def test_all_empty_hulls_have_no_origin_but_mixed_and_singleton_do(self):
        empty = point_item(0, 0, [], [])
        with self.assertRaises(WireError) as caught:
            geo.compare([empty], (0., 0.), 415.)
        self.assertEqual(str(caught.exception), "fragment_origin_ambiguous")
        grid, cells = geo.compare([empty, square(row=1)], (0., 0.), 415.)
        self.assertEqual((grid["origin_votes"], cells[0]["vertices"]), (4, []))
        self.assertEqual(len(cells[1]["vertices"]), 4)
        single = point_item(0, 0, [[0., 0., 0.]], [0.])
        grid, cells = geo.compare([single], (0., 0.), 415.)
        self.assertEqual(grid["origin_votes"], 1)
        self.assertEqual(len(cells[0]["vertices"]), 1)

    def test_close_clips_are_separate_from_grid_corners(self):
        a = square()
        a["fields"]["ConvexHullPoints"][1][0] += .0001
        _, cells = geo.compare([a], (0., 0.), 415.)
        self.assertIsNone(cells[0]["vertices"][1]["node"])
        self.assertIsNone(cells[0]["vertices"][1]["path"])
        self.assertEqual(cells[0]["vertices"][2]["node"], [1, 1])

    def test_box_rotates_grid_axes_and_has_no_radius(self):
        a = square(1, 0, size=200., turn=True)
        grid, cells = geo.compare([a], (0., 0.), None, box=True, yaw=89.7)
        self.assertEqual(grid["spacing"], 200)
        self.assertEqual(grid["quarter_turns"], 1)
        self.assertIs(grid["matches_spawn_yaw"], True)
        self.assertEqual(grid["rotation_scores"], [0, 4, 0, 0])
        self.assertIsNone(cells[0]["circle"])
        self.assertTrue(all(v["in_named_square"] for v in cells[0]["vertices"]))
        grid, _ = geo.compare([a], (0., 0.), None, box=True, yaw=180.)
        self.assertFalse(grid["matches_spawn_yaw"])

    def test_farthest_corner_uses_fitted_origin_and_spawn_center_separately(self):
        a = square(-3, -2, offset=(-15., 0.))
        a["fields"]["ExteriorSegments"] = [{"Begin": 1, "End": 2}]
        _, cells = geo.compare([a], (0., 0.), 585.)
        case = cells[0]["circle"]
        self.assertAlmostEqual(case["farthest_corner"], math.hypot(495., 320.))
        self.assertFalse(case["touches_radius"])
        self.assertTrue(case["outer_evidence"])
        a["fields"]["ExteriorSegments"] = []
        self.assertFalse(geo.compare([a], (0., 0.), 585.)[1][0]["circle"]["outer_evidence"])
        a["fields"]["ExteriorSegments"] = [{"Begin": 0, "End": 1}]
        self.assertFalse(geo.compare([a], (0., 0.), 615.)[1][0]["circle"]["outer_evidence"])

    def test_a_radius_hit_alone_supports_a_crossing_square(self):
        a = point_item(2, 0, [[320., 0., 10.], [440., 0., 9.], [320., 160., 5.]],
                       [2., 2.75, 2.5], mean=2.5)
        _, cells = geo.compare([a], (0., 0.), 440.)
        self.assertTrue(cells[0]["circle"]["touches_radius"])
        self.assertTrue(cells[0]["circle"]["outer_evidence"])
        self.assertAlmostEqual(cells[0]["mean_error"], .25 / 3)
        v = cells[0]["vertices"][1]
        self.assertEqual(v["rays"][0]["fit"], "radius")
        self.assertEqual(v["rays"][0]["from_index"], 0)
        self.assertEqual(v["rays"][0]["advance"], 120.)
        self.assertEqual(v["rays"][0]["offset"], 0.)
        self.assertIsNone(v["node"])

    def test_mean_rounds_each_addition_in_wire_order_then_divides_once(self):
        # This order distinguishes reducing in f64, reversing the sum and
        # multiplying by a rounded reciprocal.
        ds = np.array([1., .3, math.sqrt(2)], dtype=np.float32)
        total = np.cumsum(ds, dtype=np.float32)[-1]
        mean = float(total / np.float32(3))
        self.assertNotEqual(mean, float(np.float32(sum(ds.tolist()) / 3)))
        self.assertNotEqual(mean, float(np.cumsum(ds[::-1])[-1] / np.float32(3)))
        self.assertNotEqual(mean, float(total * np.float32(1 / 3)))
        a = point_item(0, 0, [[0., 0., 0.], [40., 0., 0.], [0., 160., 0.]], ds.tolist(), mean=mean)
        item = geo.compare([a], (0., 0.), 415.)[1][0]
        self.assertEqual(item["point_mean_f32"], mean)
        self.assertTrue(item["matches_point_mean_f32"])
        a["fields"]["TravelDistance"] = float(np.float32(sum(ds.tolist()) / 3))
        self.assertFalse(geo.compare([a], (0., 0.), 415.)[1][0]["matches_point_mean_f32"])
        a["fields"]["ConvexHullTravelDistances"] = [3e38] * 3
        with self.assertRaises(WireError):
            geo.compare([a], (0., 0.), 415.)

    def test_clipped_axis_diagonal_and_minimum_compared_to_the_sent_cost(self):
        for x, y, distance, label in (
                (55., 0., 57., "plus_2"), (55., 55., 57. * math.sqrt(2), "plus_2"),
                (55., 0., 54., "minus_1"), (1., 0., 1.7, "one_unit_limit"),
                (1., 0., 4.4, None), (55., 0., 56., None), (55., 55., 57., None)):
            with self.subTest(label=label, x=x, y=y):
                a = point_item(0, 0, [[0., 0., 0.], [x, y, 0.], [0., 160., 0.]],
                               [0., distance / 160., 1.])
                _, cells = geo.compare([a], (0., 0.), 415.)
                v = cells[0]["vertices"][1]
                self.assertEqual(v["rays"][0]["fit"], label)
                self.assertEqual(v["rays"][0]["diagonal"], y > 0.)
                self.assertEqual(v["matching_rays"], int(label is not None))

    def test_box_offsets_and_ambiguous_support_are_reported_without_collapsing_corners(self):
        for x, y, cost, label in ((20., 0., 20., "axis_20"), (80., 0., 55., "minus_25"),
                                  (80., 80., 55. * math.sqrt(2), "minus_25"), (80., 0., 80., None)):
            a = point_item(0, 0, [[0., 0., 0.], [x, y, 0.], [200., 0., 0.]], [0., cost / 200., 1.])
            _, cells = geo.compare([a], (0., 0.), None, box=True)
            v = cells[0]["vertices"][1]
            self.assertEqual(v["rays"][0]["fit"], label)
            self.assertEqual(len(v["rays"]), 1 if y else 2)
            self.assertEqual(v["matching_rays"], int(label is not None))

    def test_no_paths_between_components_or_nonfinite_coordinates(self):
        a = square()
        b = square(1, 0, row=1)
        _, both = geo.compare([a, b], (0., 0.), 415.)
        _, one = geo.compare([b], (0., 0.), 415.)
        self.assertTrue(both[1]["vertices"][0]["path"]["origin_path"])
        self.assertFalse(one[0]["vertices"][0]["path"]["origin_path"])
        with self.assertRaises(WireError):
            geo.compare([a], (0., math.inf), 415.)
        with self.assertRaises(WireError):
            geo.compare([a], (0., 0.), 0.)
        with self.assertRaises(WireError):
            geo.compare([a], (0., 0.), None)
