"""Component histories, successor pairing and retrospective grid comparisons."""
from hashlib import sha256
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support.evidence import actor, export, packed
from tests.support.ground import FIRE, cell, change, ground_export, prefix, window
from tests.support.isolated import invoke, read_stream, receipt
from vrfkit_tools.extract import patch_geometry
from vrfkit_tools.parquet import Export
from vrfkit_tools.parquet.patch_geometry import step_counts
from vrfkit_tools.wire import WireError


class PatchGeometryTests(unittest.TestCase):
    def setUp(self):
        d = TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = Path(d.name) / "source"

    def read(self, **options):
        root = ground_export(self.root, **{"geometry": True, **options})
        return patch_geometry.build(Export.open(root))

    def test_radii_and_nested_provenance_from_isolated_cwd(self):
        result = invoke("patch_geometry", ground_export(self.root, geometry=True))
        outer, ground = receipt(result), receipt(result / "ground")
        self.assertIn("No inferred time of application or player contact.", outer["scope"])
        self.assertIn("resolved_names by exact (name, checksum)", ground["scope"])
        self.assertIn("no ability or player semantics.", ground["scope"])
        self.assertEqual(outer["schema_version"], 1)
        self.assertEqual(ground["counts"]["changed_items"], 1)
        self.assertEqual(outer["ground_receipt_sha256"], sha256((result / "ground" / "receipt.json").read_bytes()).hexdigest())
        self.assertEqual(outer["counts"]["origin_paths"], 4)
        item, = read_stream(result, "components")
        self.assertEqual(item["prefix"]["RelativeScale3D"]["value"], [200.] * 3)
        self.assertEqual(item["open"]["time_ms"], item["prefix"]["RelativeScale3D"]["time_ms"])
        self.assertTrue(item["final"]["matches_network_items"])
        self.assertEqual(item["frame"]["spacing"], 160)
        self.assertEqual(item["frame"]["origin_xy"], [0., 0.])
        fragment, = read_stream(result, "fragments")
        self.assertEqual(fragment["physical_row_ordinal"], 7)
        self.assertEqual(fragment["vertices"][2]["path"]["step_counts"], [0, 1])
        self.assertEqual(fragment["vertices"][2]["path"]["one_predecessor"]["point_index"], 0)
        self.assertTrue(fragment["circle"]["outer_evidence"])

    def test_box_rotation_and_ambiguous_origin(self):
        box = self.read(box=True)
        record, = box.streams["components"]
        self.assertTrue(record["frame"]["matches_spawn_yaw"])
        self.assertEqual(record["frame"]["spacing"], 200)
        self.assertIsNone(box.streams["fragments"][0]["circle"])
        bad = cell(points=[(0, 0, 5), (40, 0, 5), (40, 160, 5), (0, 160, 5)])
        result = self.read(fields=[window(change((1, bad)))])
        self.assertEqual(result.problems, ("fragment_origin_ambiguous",))
        self.assertEqual(result.streams["fragments"], [])

    def test_retirement_and_successor_in_one_delta(self):
        replacement = window(change((1, cell(status=3)), (2, cell(status=2)), key=2, base=1))
        report = self.read(fields=[window(), replacement])
        original, retired, new = report.streams["fragments"]
        self.assertEqual(retired["previous_write"]["item_id"], original["item_id"])
        self.assertEqual(retired["pair"]["role"], "status_3")
        self.assertEqual(retired["pair"]["other"]["item_id"], new["item_id"])
        self.assertEqual(new["pair"]["role"], "successor")
        self.assertEqual(new["pair"]["shared_points"], 4)
        self.assertEqual(report.counts["resends"], 1)
        self.assertEqual(report.counts["network_items"], 2)
        self.assertEqual(report.counts["pairs"], 1)
        summary, = report.streams["components"]
        self.assertFalse(summary["final"]["matches_network_items"])
        self.assertTrue(summary["final"]["matches_without_status_3"])

    def test_bad_history_never_publishes_partial_writes(self):
        for reason, bad in (
            ("patch_history", change((2, cell()), key=2, base=0)),
            ("fragment_sequence", change((3, cell()), key=2, base=1)),
            ("fragment_resend", change((1, cell()), key=2, base=1)),
            ("fragment_id_conflict", change((2, cell()), key=2, base=1)),
            ("fragment_pair_missing", change((1, cell(status=3)), key=2, base=1)),
            ("fragment_pair_grid", change((1, cell(status=3)), (2, cell(x=1)), key=2, base=1)),
            ("fragment_point_count", change((2, cell(distances=[0., 1.])), key=2, base=1)),
            ("patch_cell_shape", change((2, cell(**{"40": None})), key=2, base=1)),
        ):
            with self.subTest(reason=reason):
                result = self.read(fields=[window(), window(bad)])
                self.assertEqual(result.problems, (reason,))
                self.assertEqual(result.streams["fragments"], [])
                self.assertIsNone(result.streams["components"][0]["history"])
                self.assertEqual(result.nested["ground"].counts["windows_exact"], 2)

    def test_rejected_prefix_or_ground_retains_receipt(self):
        out = invoke("patch_geometry", ground_export(self.root, fields=[*prefix(), prefix()[0], window()],
                                                      saved=[window()]), exit_code=1)
        result = receipt(out)
        self.assertEqual(result["counts"]["rejected"], 2)
        self.assertEqual(result["ground_rejection_reasons"], {"unvalidated_checkpoint_route": 1})
        self.assertEqual(result["rejection_reasons"], {"component_duplicate_member": 1})
        self.assertEqual(read_stream(out, "components")[0]["status"], "prefix_rejected")
        self.assertEqual(read_stream(out, "prefix")[-1]["raw_bits_hex"], "01")
        self.assertEqual(read_stream(out, "fragments"), [])

    def test_untyped_parent_or_conflicting_projection(self):
        for reason, changes in (("component_overlay", {"value_i64": 200}),
                                ("component_parent", {"raw_bits": b"\x04", "bit_count": 8}),
                                ("component_prefix_channel", {"channel_index": 20})):
            rows = prefix()
            rows[1].update(changes)
            result = self.read(geometry=False, fields=[*rows, window()])
            self.assertEqual(result.problems, (reason,))
        rows = prefix()
        rows[3]["raw_bits"] = packed("3d", 20., 30., 20.)[0]
        self.assertEqual(self.read(geometry=False, fields=rows).problems, ("component_scale",))

    def test_wakes_keep_the_original_frame_but_change_channel(self):
        history = [actor(20, FIRE, 100, spawn_x=0., spawn_y=0.), actor(20, FIRE, 101, "dormant"),
                   actor(20, FIRE, 102, channel_index=30)]
        result = self.read(actors=history, fields=[window(time=103, channel_index=30)])
        self.assertEqual(result.counts["actor_wakes"], 1)
        self.assertEqual(result.counts["components"], 1)
        self.assertEqual(self.read(actors=history, fields=[window(time=103)]).problems, ("component_window_channel",))
        with self.assertRaisesRegex(WireError, "patch_actor_identity"):
            self.read(actors=history[::2])

    def test_path_arithmetic_and_off_grid(self):
        self.assertEqual(step_counts(1, 0, 1.), [1, 0])
        self.assertEqual(step_counts(3, -1, 2. + 2 ** .5), [2, 1])
        self.assertIsNone(step_counts(1, 1, 1.))
        self.assertIsNone(step_counts(0, 0, 66.))
        shifted = cell(points=[(0, 0, 5), (120, 0, 5), (160, 160, 5), (0, 160, 5)],
                       distances=[0., 122 / 160, 2 ** .5, 1.])
        result = self.read(fields=[window(change((1, shifted)))])
        vertex = result.streams["fragments"][0]["vertices"][1]
        self.assertEqual(vertex["rays"][0]["fit"], "plus_2")
        self.assertIsNone(vertex["path"])

    def test_zero_radius_unobserved_and_empty(self):
        result = self.read(geometry=False, fields=prefix(radius=0., total=0))
        self.assertEqual(result.counts["components"], 1)
        self.assertEqual(result.counts["cell_writes"], 0)
        self.assertEqual(self.read(geometry=False, fields=[]).counts["unobserved"], 1)
        folder = invoke("patch_geometry", export(self.root))
        self.assertEqual(read_stream(folder, "components"), [])
        self.assertEqual(receipt(folder)["counts"]["rejected"], 0)
