import json
import unittest
from collections import deque
from pathlib import Path
from tempfile import TemporaryDirectory

from tests.support.evidence import actor, field
from tests.support.isolated import invoke
from tests.support.walls import ANCHOR, CHUNK, FLAME, SCREEN, TUNNEL, chunks, point, walls_export
from vrfkit_tools.extract import wall_paths as walls
from vrfkit_tools.parquet import Export


class WallTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "source"

    def test_isolated_four_routes_preserve_transform_widths(self):
        output = invoke("wall_paths", walls_export(self.root), directory=False)
        data = json.loads(output.read_bytes())
        self.assertIs(False, data["with_directions"])
        self.assertEqual([], data["rejected"])
        self.assertEqual(8, data["counts"]["transform_triple"])
        self.assertEqual(2, data["counts"]["projectile_links"])
        self.assertEqual(4, data["counts"]["segments"])
        for record in data["points"]:
            span = 5 if record["class_path"] == SCREEN else 2
            self.assertEqual(span, record["last_row_ordinal"] - record["first_row_ordinal"])
            self.assertNotIn("alignment", record)
        history = walls.evidence(self.root)
        self.assertEqual(4, len(list(history.segments())))
        self.assertEqual(10, history.points[-1].projectile.target.actor)
        self.assertEqual(2, len(list(history.for_actor(6))))

    def test_parent_seed_mismatch_breaks_the_link(self):
        rows = [*point(TUNNEL, 20, (1, 0, 0)), *point(TUNNEL, 50, (5, 0, 0)), *point(TUNNEL, 60, (9, 0, 0))]
        rows[4]["compatible_checksum"] = 2794273677
        result = walls.build(Export.open(walls_export(self.root, rows)))
        self.assertEqual("wrong_parent_seed", result["rejected"][0]["reason"])
        self.assertIsNone(result["points"][-1]["previous_row_ordinal"])
        self.assertEqual(0, result["counts"]["segments"])

    def test_separate_point_and_rejection_sinks(self):
        source = Export.open(walls_export(self.root))
        streamed = walls.build(source, with_directions=True, array=deque)
        expected = walls.build(source, with_directions=True)
        for key in ("points", "rejected"):
            self.assertIsInstance(streamed[key], deque)
            self.assertEqual(list(streamed[key]), expected[key])
        self.assertEqual(streamed["counts"], expected["counts"])

    def test_orientation_is_optional_and_has_no_signed_facing(self):
        rows = [*point(FLAME, 10, (0, 0, 0)), *point(FLAME, 20, (-1, 0, 0)), *point(FLAME, 30, (-1, 0, 9)),
                *point(FLAME, 40, (-1, 0, 9)), *point(FLAME, 50, (-1, 9, 9))]
        result = walls.build(Export.open(walls_export(self.root, rows)), with_directions=True)
        self.assertEqual({"current": 1., "previous": 1.}, result["points"][1]["alignment"])
        for key in ("repeated_location", "vertical", "unaligned_current", "unaligned_previous"):
            self.assertEqual(1, result["counts"][key], key)

    def test_invalid_rotation_scale_and_gap(self):
        rows = [*point(ANCHOR, 10, (1, 2, 3), rotation=(0., 0., 2.)), *point(ANCHOR, 20, (0, 0, 0), rotation=(.2, 0., 0.)),
                *point(ANCHOR, 30, (1, 2, 3), scale=(1., 0., 1.)), *point(ANCHOR, 40, (1, 2, 3))]
        rows.insert(-1, field("Gap", 40))
        history = walls.evidence(walls_export(self.root, rows))
        self.assertFalse(history.points)
        self.assertEqual(["norm_exceeded", "non_yaw", "non_unit_scale", "nonconsecutive", "nonconsecutive"],
                         [r.reason for r in history.rejected])

    def test_sparse_chunk_targets_never_resolve_retroactively(self):
        rows = [chunks(10, (0, 16)), chunks(30, (1, 14)), chunks(50, (1, 14)), chunks(60, (0, 14), (1, 14)),
                chunks(70, (1, 16))]
        history = walls.evidence(walls_export(self.root, rows, extra=[actor(16, CHUNK, time=20), actor(14, CHUNK, 35, "close")]))
        one, two, three, last = history.paths(12)
        self.assertEqual([], list(one.live_chunks()))
        self.assertEqual([14], [s.reference for s in two.live_chunks()])
        self.assertEqual([], list(three.live_chunks()))
        self.assertEqual("chunk_duplicate", history.rejected[0].reason)
        self.assertIsNone(last.slots[0])
        self.assertEqual([16], [s.reference for s in last.live_chunks()])
