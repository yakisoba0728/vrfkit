import json
import os
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from tests.support.evidence import export, field, write
from vrfkit_tools.core.columnar import batch_records
from vrfkit_tools.parquet import Export, discover_exports, match_labels, read_declarations, rows
from vrfkit_tools.parquet._io import loads, staging
from vrfkit_tools.parquet.reader import FieldScan, write_table
from vrfkit_tools.wire import InputError


class ReaderTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.work = Path(folder.name).resolve()
        self.root = self.work / "export"
        self.root.mkdir()

    def test_batch_and_dictionary_boundaries(self):
        path = self.root / "fields.parquet"
        table = pa.table({"field_name": pa.array(["A", None, "B", "A", "C", "A"]).dictionary_encode(),
                          "time_ms": [1, 2, 3, 4, 5, 6]})
        pq.write_table(table, path, row_group_size=2)
        hits = list(rows(path, select=match_labels("field_name", ["A"]), batch_size=3))
        self.assertEqual([(i, row["time_ms"]) for i, row in hits], [(0, 1), (3, 4), (5, 6)])
        self.assertEqual(list(rows(path, ["time_ms"], window=("time_ms", 4, 5))), [(3, {"time_ms": 4})])
        self.assertEqual(len(list(rows(path, []))), 6)
        with self.assertRaises(InputError):
            list(rows(path, select=lambda b: pa.array([True])))
        with self.assertRaises(InputError):
            list(rows(path, ["time_ms", "time_ms"]))

    def test_schema_checks_run_on_empty_tables(self):
        path = self.root / "fields.parquet"
        pq.write_table(pa.table({"field_name": pa.array([], pa.uint32())}), path)
        with self.assertRaises(InputError):
            list(rows(path, text=["field_name"]))
        with self.assertRaises(InputError):
            list(rows(path, ["group_path"]))

    def test_filtered_empty_projection_keeps_ordinals_and_checks_window_mask(self):
        write(self.root, "fields", [field("A", i) for i in range(5)])
        path = self.root / "fields.parquet"
        hits = rows(path, [], select=lambda b: pa.array([True] + [None] * (len(b) - 1)), batch_size=2)
        self.assertEqual(list(hits), [(0, {}), (2, {}), (4, {})])
        for mask in ([True] * 5, pa.array([1] * 5), pa.array([True])):
            with self.subTest(kind=type(mask)), self.assertRaises(InputError):
                list(rows(path, window=("time_ms", 1, 3), select=lambda _: mask))

    def test_shared_fields_keep_batch_local_dictionaries_and_independent_copies(self):
        source = Export.open(export(self.root))
        values = [field(name, i, value=i) for i, name in enumerate(("A", None, "B", "A", "C", "B"))]
        path = source.table("fields")
        original = pa.Table.from_pylist(values, schema=pq.read_schema(path))
        index = original.schema.get_field_index("field_name")
        chunks = [original.column(index).slice(i, 2).combine_chunks().dictionary_encode() for i in (0, 2, 4)]
        table = original.set_column(index, "field_name", pa.chunked_array(chunks))
        pq.write_table(table, path, row_group_size=2)
        expected = list(source.fields(["A", "B"]))
        for budget in (0, FieldScan.BUFFER_BYTES):
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget):
                scan = FieldScan(source)
                later = scan.defer(["A", "B"])
                empty = scan.defer(["absent"])
                primary = list(scan.fields(["A"]))
                self.assertEqual([i for i, _ in primary], [0, 3])
                primary[0][1]["value_i64"] = 11
                self.assertEqual(list(later), expected)
                self.assertEqual(list(empty), [])

    def test_late_filters_only_see_selected_columns_and_keep_original_offsets(self):
        source = Export.open(export(self.root, fields=[field(k, i) for i, k in
                                                       enumerate(("A", "B", None, "A", "A", "B"))]))

        def refine(batch):
            self.assertEqual(batch.schema.names, ["time_ms"])
            self.assertEqual(batch["time_ms"].to_pylist(), [0, 3, 4])
            return pa.array([False, True, None])

        for budget in (0, FieldScan.BUFFER_BYTES):
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget):
                scan = FieldScan(source)
                for names in ([], ["unknown"], ["time_ms", "time_ms"]):
                    with self.assertRaises(InputError):
                        scan.defer(["A"], columns=names)
                later = scan.defer(["A"], columns=["time_ms"])
                invalid = scan.defer(["A"])
                self.assertEqual([i for i, _ in scan.fields(["B"])], [1, 5])
                self.assertEqual(list(later.where(refine)), [(3, {"time_ms": 3})])
                with self.assertRaisesRegex(InputError, "consumed"):
                    list(later)
                with self.assertRaisesRegex(InputError, "selection"):
                    list(invalid.where(lambda b: pa.array([False])))

    def test_shared_fields_cannot_publish_partial_results(self):
        source = Export.open(export(self.root, fields=[field("A"), field("B")]))
        scan = FieldScan(source)
        later = scan.defer(["B"])
        primary = scan.fields(["A"])
        next(primary)
        primary.close()
        with self.assertRaisesRegex(InputError, "incomplete"):
            list(later)
        with self.assertRaises(InputError):
            scan.defer(["A"])
        with self.assertRaises(InputError):
            list(scan.fields(["B"]))

    def test_dictionary_selection_preserves_nulls_offsets_and_integer_precision(self):
        words = pa.array(["unused", "b", None, "a", "b"])
        indices = pa.array([3, 1, None, 2, 4] * 40, type=pa.int8())
        column = pa.DictionaryArray.from_arrays(indices, words)
        batch = pa.RecordBatch.from_pydict({
            "label": column,
            "number": pa.array([2**64 - 1, None, 0, 2**53 + 1, 6] * 40, type=pa.uint64()),
            "empty": pa.nulls(200, type=pa.string()),
        })
        selected = batch.slice(3, 185)
        self.assertEqual(list(batch_records(selected)), selected.to_pylist())
        self.assertEqual(list(batch_records(selected.slice(2, 19))), selected.slice(2, 19).to_pylist())

    def test_discovery_skips_unpublished_folders(self):
        for folder in ("case", ".case.vrfkit-staging-3-2", ".case.vrfkit-previous-5-4"):
            export(self.root / folder, fields=[field("Test")])
        skipped = []
        self.assertEqual(discover_exports([self.root, self.root / "case"], skipped), [self.root / "case"])
        self.assertEqual(len(skipped), 2)

    def test_registry_preserves_nullable_values_and_validates_every_coordinate(self):
        source = Export.open(export(self.root))
        path = source.table("net_guids")
        names = pa.array(["one", None, "two"]).dictionary_encode()

        def registry(guids, outers):
            table = pa.table({"net_guid": guids, "outer_net_guid": outers, "path": names})
            pq.write_table(table, path, row_group_size=2)
            return source.registry()

        self.assertEqual(registry([1, 2, 3], [None, 1, 2**32 - 1]),
                         {1: ("one", None), 2: (None, 1), 3: ("two", 2**32 - 1)})
        self.assertEqual(source.names(), ({1: "one", 3: "two"}, set()))
        self.assertEqual(source.names(predicate=lambda label: label.endswith("e")), ({1: "one"}, set()))
        for bad in ([1, 2, 1], [1, None, 2], [1, 2, 2**32], [True, False, True], [1., 2., 3.]):
            with self.subTest(keys=bad), self.assertRaises(InputError):
                registry(bad, [None] * 3)
        for bad in (-1, 2**32, True, 2.0):
            with self.subTest(outer=bad), self.assertRaises(InputError):
                registry([1, 2, 3], [None, None, bad])

        saved = source.table("checkpoint_net_guids")
        table = pa.table({"net_guid": [1, 2, 1], "outer_net_guid": pa.nulls(3),
                          "path": names, "checkpoint_index": [0, 0, 1]})
        pq.write_table(table, saved)
        self.assertEqual(source.registry(checkpoint=True),
                         {(0, 1): ("one", None), (0, 2): (None, None), (1, 1): ("two", None)})
        pq.write_table(table.set_column(3, "checkpoint_index", pa.array([0, 0, None])), saved)
        with self.assertRaises(InputError):
            source.registry(checkpoint=True)

    def test_same_checkpoint_label_never_merges_indices(self):
        export(self.root)
        keys = [dict(checkpoint_index=index, checkpoint_id="same") for index in range(2)]
        write(self.root, "checkpoint_export_groups",
              [dict(key, ordinal=0, group_path="/G", declared_slots=1) for key in keys])
        fields = [dict(key, group_ordinal=0, rendered_name="A", compatible_checksum=i, handle=0)
                  for i, key in enumerate(keys)]
        write(self.root, "checkpoint_export_fields", fields)
        info = Export.open(self.root).info
        result = read_declarations(self.root, info, ["/G"])
        self.assertEqual([result[i].members["/G"][0] for i in range(2)], [("A", 0), ("A", 1)])
        write(self.root, "checkpoint_export_fields", fields + fields[:1])
        self.assertNotIn(0, read_declarations(self.root, info, ["/G"]))
        fields[0]["checkpoint_id"] = "mismatch"
        write(self.root, "checkpoint_export_fields", fields)
        with self.assertRaises(InputError):
            read_declarations(self.root, info, ["/G"])

    def test_strict_document_and_alias_checks(self):
        for text in ('{"a":1,"a":1}', '{"b":NaN}', '{"c":1e999}', '[]]'):
            with self.assertRaises(InputError):
                loads(text)
        export(self.root)
        with self.assertRaises(InputError), staging(self.root, self.root / "manifest.json"):
            self.fail("manifest must remain intact")
        with self.assertRaises(InputError), staging(self.root, self.root / "out", directory=True):
            self.fail("output within source")
        with self.assertRaises(InputError), staging(self.root, self.work / "out", self.work / "out"):
            self.fail("repeated destination")

    def test_projected_declarations_still_validate_unselected_physical_joins(self):
        export(self.root)
        key = dict(checkpoint_index=0, checkpoint_id="copy")
        groups = [dict(key, ordinal=i, path_name_index=i, group_path=name, declared_slots=2)
                  for i, name in enumerate(("/Target", "/Other"))]
        fields = [dict(key, group_ordinal=i, path_name_index=i, handle=1,
                       rendered_name="Test", compatible_checksum=3) for i in range(2)]
        write(self.root, "checkpoint_export_groups", groups)
        write(self.root, "checkpoint_export_fields", fields)
        info = Export.open(self.root).info
        result = read_declarations(self.root, info, ["/Target"])
        self.assertEqual(result[0].members, {"/Target": {1: ("Test", 3)}})
        for edit in (dict(checkpoint_id="other"), dict(group_ordinal=3), dict(path_name_index=0),
                     dict(compatible_checksum=None), dict(rendered_name=None)):
            write(self.root, "checkpoint_export_fields", [fields[0], fields[1] | edit])
            with self.subTest(edit=edit), self.assertRaises(InputError):
                read_declarations(self.root, info, ["/Target"])

    def test_json_depth_ignores_quoted_structures_and_limits_nesting(self):
        text = ('"[' + "\\" + '{') * 600
        self.assertEqual(loads(json.dumps({"brackets": text})), {"brackets": text})
        self.assertEqual(len(loads(b"[" * 512 + b"]" * 512)), 1)
        for value in (b"[" * 513 + b"]" * 513, '{"x":' * 513 + "0" + "}" * 513, b"\xff\xfe{\0}\0"):
            with self.assertRaises(InputError):
                loads(value)

    def test_large_integer_tokens_are_input_errors_for_both_zero_modes(self):
        limit = sys.get_int_max_str_digits()
        if limit:
            for preserve in (False, True):
                with self.assertRaises(InputError):
                    loads("9" * (limit + 1), preserve_negative_zero=preserve)
        self.assertIs(type(loads("-0")), int)
        self.assertIs(type(loads("-0", preserve_negative_zero=True)), float)

    def test_pair_restores_both_on_second_failure(self):
        first, second = self.work / "a", self.work / "b"
        for p in (first, second):
            p.write_bytes(b"original")
        replace = os.replace

        def fail_second(src, dest):
            if dest == second:
                raise OSError("publication interrupted")
            replace(src, dest)

        with patch.object(os, "replace", fail_second), self.assertRaises(OSError):
            with staging(self.root, first, second) as outputs:
                for out in outputs:
                    out.write_bytes(b"new")
        self.assertEqual([p.read_bytes() for p in (first, second)], [b"original"] * 2)
        self.assertEqual(set(self.work.iterdir()), {first, second, self.root})

    def test_interruption_after_a_rename_keeps_pairs_consistent(self):
        first, second = self.work / "one", self.work / "two"
        replace = os.replace
        for interrupt_after in (first, second):
            for path in (first, second):
                path.write_bytes(b"previous")

            def interrupt(stage, target):
                replace(stage, target)
                if stage.name == "result" and target == interrupt_after:
                    raise KeyboardInterrupt

            with self.subTest(after=interrupt_after.name), patch.object(os, "replace", interrupt):
                with self.assertRaises(KeyboardInterrupt), staging(self.root, first, second) as pair:
                    for stage in pair:
                        stage.write_bytes(b"current")
            expected = b"previous" if interrupt_after == first else b"current"
            self.assertEqual([p.read_bytes() for p in (first, second)], [expected, expected])
            self.assertEqual(set(self.work.iterdir()), {first, second, self.root})

    def test_rollback_failure_keeps_original_outside_temporary_folders(self):
        first, second = self.work / "one", self.work / "two"
        first.write_bytes(b"previous")
        replace = os.replace

        def fail(stage, target):
            if target == second or stage.name != "result":
                raise OSError("failure")
            replace(stage, target)

        with patch.object(os, "link", side_effect=OSError), patch.object(os, "replace", fail):
            with self.assertRaises(OSError), staging(self.root, first, second) as pair:
                for stage in pair:
                    stage.write_bytes(b"current")
        recovery, = self.work.glob(".vrfkit-*.previous")
        self.assertEqual(recovery.read_bytes(), b"previous")
        self.assertFalse(second.exists())

    def test_same_size_replacement_rejected_while_reads_allowed(self):
        dest = self.work / "report"
        dest.write_bytes(b"old")
        with staging(self.root, dest) as (stage,):
            stage.write_bytes(b"new")
            dest.read_bytes()
        self.assertEqual(dest.read_bytes(), b"new")
        with self.assertRaises(InputError), staging(self.root, dest) as (stage,):
            stage.write_bytes(b"bad")
            other = self.work / "other"
            other.write_bytes(b"alt")
            os.replace(other, dest)
        self.assertEqual(dest.read_bytes(), b"alt")

    def test_strict_table_rejects_lossy_values_before_writing(self):
        out = self.work / "strict.parquet"
        for kind, value in (("i", 1.5), ("L", [3.5]), ("f", 1.001), ("d", float("inf")), ("d", 1)):
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                write_table(out, [dict(value=value)], "value:" + kind, strict=True)
            self.assertFalse(out.exists())
        write_table(out, [dict(value=[-1, None, 5])], "value:L", strict=True)
        self.assertEqual(pq.read_table(out).to_pylist(), [dict(value=[-1, None, 5])])
