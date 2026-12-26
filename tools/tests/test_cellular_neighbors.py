"""Fitted distances and quarter turns with independent synthetic planes."""
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import cellular_grid as cg
import cellular_neighbors as neighbors
from cellular_fixtures import BUILD, DECL, P, T, actor, grid


def data(yaw=0., owner=T, valid=True):
    v = "11.09" if owner == P else "13.05"
    q = cg.decode(grid(owner, valid=valid), BUILD + v, DECL, actor(owner, spawn_yaw=yaw))
    return dict(q, **neighbors.analyze(q))


def plane(yaw=0., *, shift=0., normal=19660):
    d = data(yaw)
    # Normal proportional to (3, 0, 4), along the grid X axis.
    d["nodes"][7].update(normal=(normal / 32767, 0., 26214 / 32767), floor_z=7. - 150. + shift)
    return neighbors.analyze(d)["plane_checks"]


class NeighborTests(unittest.TestCase):
    def test_flags_without_a_world_frame(self):
        for yaw in (45., 135., -45., float("nan"), None):
            d = data(yaw)
            self.assertIsNone(d["frame"])
            self.assertIsNone(d["nodes"][6]["world_xy"])
            self.assertIsNone(d["plane_checks"])
            self.assertIsNone(neighbors.square(d, {}))
        pit = data(0., P)
        self.assertIsNone(pit["frame"])
        self.assertTrue(pit["nodes"][7]["edge_point"])
        self.assertEqual(pit["nodes"][0]["step_from"], [])
        empty = data(valid=False)
        self.assertIsNone(empty["nodes"])
        self.assertIsNone(empty["max_matches_state_3"])

    def test_bad_spawn_types_have_no_world_frame(self):
        for key in ("spawn_x", "spawn_y", "spawn_yaw"):
            for bad in (False, "0"):
                with self.subTest(key=key, bad=bad):
                    opened = actor(T, **{key: bad}).opens[200]
                    self.assertIsNone(neighbors._frame(opened))

    def test_all_quarter_turns_and_negative_yaw(self):
        for angle, q, xy in ((0., 0, (210., 20.)), (44., 0, (210., 20.)), (46., 1, (10., 220.)),
                             (190., 2, (-190., 20.)), (-80., 3, (10., -180.)), (357., 0, (210., 20.))):
            d = data(angle)
            self.assertEqual(d["frame"], {"spacing": 200, "origin_xy": (10., 20.), "quarter_turns": q})
            self.assertEqual(d["nodes"][7]["world_xy"], xy)
            self.assertEqual(d["nodes"][6]["world_xy"], (10., 20.))
            self.assertEqual(d["nodes"][8]["index"], 8)

    def test_chebyshev_neighbors_and_matching_predecessor(self):
        d = data()
        self.assertTrue(d["max_matches_state_3"])
        nodes = d["nodes"]
        self.assertEqual(nodes[6]["nearby_state_3"], [6, 7])
        self.assertEqual(nodes[0]["nearby_state_3"], [6])
        self.assertEqual(nodes[4]["nearby_state_3"], [])
        self.assertEqual(nodes[6]["step_from"], [])
        self.assertEqual(nodes[7]["step_from"], [6])
        self.assertEqual(nodes[7]["step_with_same_heights"], [])
        self.assertEqual(nodes[8]["step_from"], [7])
        self.assertEqual(nodes[8]["step_with_same_heights"], [7])
        nodes[8]["ceiling_z"] += .5
        self.assertEqual(neighbors.analyze(d)["nodes"][8]["step_with_same_heights"], [])
        nodes[8].update(ceiling_z=68., floor_z=5.)
        self.assertEqual(neighbors.analyze(d)["nodes"][8]["step_with_same_heights"], [])
        self.assertFalse(neighbors.analyze(dict(d, max_distance=2.))["max_matches_state_3"])

    def test_distance_comparison_uses_two_f32_operands(self):
        d = data()
        # 1 + the nearest f32 sqrt(2) rounds upward at a halfway case.
        value, = struct.unpack("<f", struct.pack("<I", 0x401a827a))
        d["nodes"][13].update(status=2, distance=value, floor_z=6., ceiling_z=68.)
        q = neighbors.analyze(d)["nodes"][13]
        self.assertEqual(q["step_from"], [7])
        d["nodes"][13]["distance"] = value - 2 ** -22
        self.assertEqual(neighbors.analyze(d)["nodes"][13]["step_from"], [])
        d["nodes"][13]["distance"] = value
        # Deliberately move the first operand by two f32 units. Now the
        # halfway case rounds down, unlike adding a full-precision sqrt(2).
        d["nodes"][7]["distance"] = 1. + 2 ** -22
        self.assertEqual(neighbors.analyze(d)["nodes"][13]["step_from"], [7])
        d["nodes"][7]["status"] = 2
        self.assertEqual(neighbors.analyze(d)["nodes"][13]["step_from"], [])

    def test_plane_evidence_keeps_contradictions_and_thresholds(self):
        good, = plane()
        self.assertTrue(good["within_tolerance"])
        self.assertEqual((good["from"], good["to"]), (6, 7))
        self.assertAlmostEqual(good["plane_residual"], (19660 * 200 - 26214 * 150) / 32767)
        self.assertEqual(len(plane(normal=19663)), 1)
        self.assertEqual(plane(normal=19664), [])
        self.assertEqual(plane(shift=150.), [])
        self.assertFalse(plane(shift=1.)[0]["within_tolerance"])
        self.assertFalse(plane(90.)[0]["within_tolerance"])
        # A change to a state outside 3 removes evidence without changing the grid.
        d = data()
        d["nodes"][7].update(status=2, normal=d["nodes"][6]["normal"])
        self.assertEqual(neighbors.analyze(d)["plane_checks"], [])

    def test_position_uses_inverse_rotation_and_floor_on_signed_axes(self):
        d = data(90.)
        near = neighbors.square(d, {"pos_x": 11., "pos_y": 20., "pos_z": 108.})
        self.assertEqual(near["lower_xy"], (0, -1))
        # Grid coordinates (0.5, -0.25) relative to the actor.
        q = neighbors.square(d, {"pos_x": 60., "pos_y": 120., "pos_z": 107.})
        self.assertEqual(q["lower_xy"], (0, -1))
        self.assertEqual([r["index"] for r in q["corners"]], [1, 6, 2, 7])
        self.assertTrue(q["has_state_3"])
        self.assertEqual(q["corners"][1], {"status": 3, "index": 6, "height_above_floor": 100.})
        edge = neighbors.square(d, {"pos_x": 250., "pos_y": -270., "pos_z": 77.})
        self.assertEqual([r["index"] for r in edge["corners"]], [0])
        far = neighbors.square(d, {"pos_x": 10., "pos_y": 3000., "pos_z": 0.})
        self.assertEqual(far["corners"], [])
        self.assertFalse(far["has_state_3"])
