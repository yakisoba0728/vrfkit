import json
import os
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
from vrfkit_tools.parquet.reader import write_table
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
