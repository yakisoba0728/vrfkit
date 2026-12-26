"""Straight and diagonal step evidence using only synthetic coordinates."""
import math
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from fragment_paths import GridPaths, counts


def add(paths, x, y, d, row, *, index=0, point=0, z=0.):
    address = dict(physical_row_ordinal=row, entry_index=0, item_index=index, item_id=10 + row)
    return paths.add((x, y), d, z, address, point)


class PathTests(unittest.TestCase):
    def test_counts_match_every_endpoint_of_short_walks(self):
        # A forward walk is independent of the displacement formula.
        axial = {(0, 0)}
        for straight in range(6):
            endpoints = axial
            for diagonal in range(6):
                d = straight + math.sqrt(2) * diagonal
                for x in range(-10, 11):
                    for y in range(-10, 11):
                        want = [straight, diagonal] if (x, y) in endpoints else None
                        self.assertEqual(counts(x, y, d), want)
                endpoints = {(x + i, y + j) for x, y in endpoints for i in (-1, 1) for j in (-1, 1)}
            axial = {(x + i, y + j) for x, y in axial for i, j in ((-1, 0), (1, 0), (0, -1), (0, 1))}
        self.assertEqual(counts(64, 0, 64.), [64, 0])
        self.assertIsNone(counts(65, 0, 65.))
        self.assertIsNone(counts(0, 0, float("nan")))

    def test_integer_steps_check_displacement_parity_residual_and_bound(self):
        self.assertEqual(counts(2, 1, 1 + math.sqrt(2)), [1, 1])
        self.assertEqual(counts(-1, 1, 2), [2, 0])
        self.assertEqual(counts(0, 0, 0), [0, 0])
        self.assertEqual(counts(1, 0, 1 + .000009), [1, 0])
        for args in ((1, 0, 1.000011), (1, 0, 2), (2, 2, 2), (3, 1, 2 * math.sqrt(2)),
                     (0, 0, -2), (0, 0, 1e35), (2, 0, 2.1), (0, 0, math.sqrt(2))):
            with self.subTest(args=args):
                self.assertIsNone(counts(*args))

    def test_detour_cost_can_have_a_path_even_when_the_direct_diagonal_does_not_match(self):
        paths = GridPaths()
        start = add(paths, 0, 0, 0., 1)
        first = add(paths, 1, 0, 1., 2, index=1, point=2, z=5)
        detour = add(paths, 1, 1, 2., 3, z=59)
        paths.link()
        self.assertTrue(start["origin_path"])
        self.assertIsNone(start["one_predecessor"])
        self.assertTrue(first["octile_match"])
        self.assertFalse(detour["octile_match"])
        self.assertAlmostEqual(detour["octile_cost"], math.sqrt(2))
        self.assertEqual(detour["step_counts"], [2, 0])
        self.assertTrue(detour["origin_path"])
        self.assertEqual(detour["candidate_writes"], 1)
        parent = detour["one_predecessor"]
        self.assertEqual(parent["physical_row_ordinal"], 2)
        self.assertEqual(parent["item_index"], 1)
        self.assertEqual(parent["point_index"], 2)
        self.assertFalse(parent["later_write"])
        self.assertEqual(parent["height_difference"], 54.)

    def test_trace_is_retrospective_with_an_explicit_later_witness(self):
        paths = GridPaths()
        z = add(paths, -2, 2, 2 * math.sqrt(2), 3)
        add(paths, -1, 1, math.sqrt(2), 5)
        add(paths, 0, 0, 0., 1)
        paths.link()
        self.assertTrue(z["origin_path"])
        self.assertTrue(z["one_predecessor"]["later_write"])
        self.assertEqual(z["step_counts"], [0, 2])

    def test_equal_cost_writes_remain_separate_with_stable_witness_order(self):
        paths = GridPaths()
        add(paths, 0, 0, 0., 1)
        add(paths, 0, 1, 1., 8)
        add(paths, 0, 1, 1., 2, index=2)
        add(paths, 1, 0, 1., 2, index=1)
        dest = add(paths, 1, 1, 2., 2, index=3)
        paths.link()
        self.assertEqual(dest["candidate_writes"], 3)
        self.assertEqual(dest["one_predecessor"]["item_index"], 1)
        self.assertFalse(dest["one_predecessor"]["later_write"])

    def test_earlier_item_in_same_packet_can_use_a_later_item_as_evidence(self):
        paths = GridPaths()
        dest = add(paths, 0, 1, 1., 4, index=0)
        add(paths, 0, 0, 0., 4, index=1)
        paths.link()
        self.assertIs(dest["one_predecessor"]["later_write"], True)

    def test_neither_a_hidden_jump_nor_a_nearby_disconnected_sample_can_bridge_a_gap(self):
        paths = GridPaths()
        add(paths, 0, 0, 0., 1)
        false_start = add(paths, 1, 0, 0., 2)
        isolated = add(paths, 2, 0, 2., 3)
        dest = add(paths, 3, 0, 3., 4)
        bad = add(paths, 0, 1, 1.01, 5)
        diag = add(paths, 1, 1, 1., 6)
        paths.link()
        for result in (false_start, isolated, dest, bad, diag):
            self.assertFalse(result["origin_path"])
            self.assertIsNone(result["one_predecessor"])
            self.assertEqual(result["candidate_writes"], 0)
        self.assertTrue(dest["octile_match"])
        self.assertEqual(isolated["step_counts"], [2, 0])
        self.assertIsNone(bad["step_counts"])
