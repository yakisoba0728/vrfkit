"""Ground cells use replay-local handles and preserve rejected windows."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import pyarrow.parquet as pq

from tests.support.evidence import Window, actor, export, packed, write
from tests.support.ground import (CACHE, CLASS, COLUMNS, DECLARED, FIRE, cell, change,
                                  ground_export, window)
from tests.support.isolated import invoke, read_stream, receipt
from vrfkit_tools.extract import ground_volumes, write_view
from vrfkit_tools.parquet import Export
from vrfkit_tools.wire import InputError


class GroundTests(unittest.TestCase):
    def setUp(self):
        d = TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = Path(d.name).resolve() / "source"

    def decode(self, **options):
        return ground_volumes.build(Export.open(ground_export(self.root, **options)))

    def test_kind_and_route_filter_retains_gaps_and_optional_prefixes_in_both_populations(self):
        fields = [window(group_path="unrelated"), window(field_name=None),
                  window(field_name="prefix"), window(tail=True)]
        actors = [actor(20, FIRE), actor(20, "unrelated", 2, "close")]
        source = Export.open(ground_export(self.root, fields=fields, saved=fields, actors=actors))
        narrow = ground_volumes.build(source)
        prefixes = []
        full = ground_volumes.build(source, prefixes=prefixes)
        self.assertEqual(narrow, full)
        self.assertEqual([(p, i, r["field_name"]) for p, i, r in prefixes],
                         [(p, i, name) for p in ("fields", "checkpoint_fields")
                          for i, name in ((1, None), (2, "prefix"))])
        self.assertEqual([r["physical_row_ordinal"] for r in narrow.streams["windows"]], [3, 3])
        self.assertEqual(narrow.streams["items"][0]["owner_class_path"], FIRE)

    def test_both_routes_hull_and_contract(self):
        root = ground_export(self.root, fields=[window(tail=True), window(box=True)])
        for name in ("checkpoint_actors", "checkpoint_net_guids", "events"):
            (root / (name + ".parquet")).unlink()
        out = invoke("ground_volumes", root)
        result = receipt(out)
        self.assertEqual(len(result["input_sha256_before"]), 7)
        self.assertEqual(result["schema_version"], 2)
        self.assertEqual(result["counts"]["items_complete"], 2)
        self.assertEqual(result["counts"]["array_elements"], 26)
        self.assertEqual(result["declarations"]["resolved_names"], {"X": "GridPos.X", "Y": "GridPos.Y", "253": "ID"})
        first, other = read_stream(out, "items")
        self.assertEqual(first["window_kind"], "rep_layout_tail")
        self.assertEqual(other["route"], "declared_class")
        self.assertEqual(first["hull"]["points_xy"], [[0., 0.], [160., 0.], [160., 160.], [0., 160.]])
        self.assertEqual(first["fields"]["ExteriorSegments"], [{"Begin": 1, "End": 2}])
        self.assertEqual(first["fields"]["TJunctions"], {"untyped_bits": 16, "value_hex": "0"})
        self.assertEqual(first["owner_class_path"], FIRE)
        self.assertIsNone(first["status_name"])

    def test_status_is_scoped_and_untyped_is_not_inferred(self):
        result = self.decode(build="++Ares-Core+release-13.06",
                             fields=[window(change((1, cell(status=3, **{"36": packed("H", 33)})),
                                                   (2, cell(status=5)), deletes=[9]))])
        self.assertEqual(result.counts["status_named"], 1)
        self.assertEqual(result.counts["status_unnamed_value"], 1)
        self.assertEqual(result.counts["untyped_nonzero_members"], 1)
        self.assertEqual(result.streams["items"][0]["status_name"], "Invalid")
        self.assertEqual(result.streams["windows"][0]["entries"][0]["deleted_item_ids"], [9])
        older = self.decode(build="++Ares-Core+release-13.06", fields=[window(box=True)])
        self.assertEqual(older.problems, ("unvalidated_build",))

    def test_handle_movement_and_partial_evidence(self):
        members = dict(COLUMNS)
        members[60] = members.pop(40)
        shifted = {**DECLARED, CLASS: members}
        result = self.decode(fields=[window(change((5, [(60, packed("f", 100))])))],
                             actors=[actor(20, FIRE), actor(20, None)], guids=[],
                             schema=shifted, saved_schema=shifted)
        self.assertEqual(result.counts["items_partial"], 1)
        self.assertEqual(result.counts["owner_class_ambiguous"], 1)
        self.assertEqual(result.counts["object_guid_unresolved"], 1)
        row, = result.streams["items"]
        self.assertEqual(row["fields"], {"Ceiling": 100.})
        self.assertIsNone(row["hull"])

    def test_rejections_have_whole_window_granularity(self):
        leaf = (40, packed("f", 15.))
        for kind, data in (
            ("misplaced_member", [(31, packed("3d", 0., 0., 0.))]),
            ("duplicate_member", [leaf, leaf]),
            ("undeclared_member_handle", [(80, leaf[1])]),
            ("nonfinite_value", [(40, packed("f", float("inf")))]),
            ("member_width_mismatch", [(40, packed("d", 1.))]),
            ("partial_array", [(30, Window().packed(1, 0).done())]),
            ("partial_element", [(30, Window().packed(1, 1, 0, 0).done())]),
            ("array_index_order", [(30, Window().packed(2, 2).done())]),
            ("array_index_bounds", [(30, Window().packed(1, 2).done())]),
            ("array_count_bounds", [(30, Window().packed(4097).done())]),
        ):
            with self.subTest(kind=kind):
                payload = change((1, cell()), (2, data))
                result = self.decode(fields=[window(payload)])
                self.assertEqual(result.problems, (kind,))
                self.assertEqual(result.counts["array_elements"], 0)
                self.assertEqual(result.streams["items"], [])
                self.assertEqual(result.streams["windows"][0]["raw_bits_hex"], payload[0].hex())

    def test_inconsistent_declarations_and_slot_widths(self):
        other = {**DECLARED, CLASS: {40: ("Other", 100)}}
        self.assertEqual(self.decode(saved_schema=other).problems, ("declaration_conflict",))
        self.assertEqual(self.decode(saved_schema={}).problems, ("cnc_slots_undeclared",))
        unknown = self.decode(schema={CLASS: COLUMNS}, saved_schema={CACHE: {1: ("Other", 42)}})
        self.assertEqual(unknown.problems, ("undeclared_cnc_handle",))
        root = ground_export(self.root)
        path = root / "checkpoint_export_fields.parquet"
        rows = pq.read_table(path).to_pylist()
        rows[0]["slot"] = 100
        write(root, "checkpoint_export_fields", rows)
        self.assertEqual(ground_volumes.build(Export.open(root)).problems, ("declaration_conflict",))

    def test_legacy_path_index_join_is_symmetric(self):
        root = ground_export(self.root)
        for index, (table, col) in enumerate((("groups", "ordinal"), ("fields", "group_ordinal"))):
            file = root / ("checkpoint_export_" + table + ".parquet")
            projected = pq.read_table(file).drop([col])
            pq.write_table(projected, file)
            result = ground_volumes.build(Export.open(root))
            self.assertEqual(result.problems, () if index else ("declaration_conflict",))

    def test_rejected_checkpoint_never_creates_cells(self):
        root = ground_export(self.root, fields=[window(), window(value_bool=False)], saved=[window()])
        out = invoke("ground_volumes", root, exit_code=1)
        self.assertEqual(receipt(out)["rejection_reasons"], {"route_identity": 1, "unvalidated_checkpoint_route": 1})
        self.assertEqual(len(read_stream(out, "items")), 1)
        self.assertEqual(read_stream(out, "windows")[-1]["identity"]["checkpoint_index"], 0)

    def test_missing_checkpoint_and_empty_report(self):
        out = invoke("ground_volumes", export(self.root))
        self.assertEqual(read_stream(out, "items"), [])
        self.assertEqual(read_stream(out, "windows"), [])
        (self.root / "checkpoint_fields.parquet").unlink()
        with self.assertRaises(InputError):
            write_view(self.root, view="ground_volumes", out=self.root.parent / "absent")
