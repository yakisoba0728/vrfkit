"""Physical coverage counts rows once and never substitutes truthiness for null."""
import io
import json
import sys
import time
from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, denied_stat, read_parquet, run_cli
import summarize_value_coverage as coverage


class FullDiskStdout(io.StringIO):
    """A stream that cannot be written to."""

    def write(self, text):
        raise OSError("disk full")


class PhysicalCoverageTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()

    def write(self, directory, filename="fields.parquet"):
        directory.mkdir(exist_ok=True)
        (directory / "manifest.json").write_text("{}", encoding="utf-8")
        pq.write_table(pa.table({
            "group_path": pa.array(["/Game/Test"] * 5),
            "field_name": pa.array(["ReviewedField"] * 5),
            "value_i64": pa.array([0, None, None, None, 7], type=pa.int64()),
            "value_f64": pa.array([None, None, None, None, 2.5], type=pa.float64()),
            "value_bool": pa.array([None, False, None, None, None], type=pa.bool_()),
            "value_str": pa.array([None, None, "", None, None], type=pa.string()),
        }), directory / filename)

    def test_null_union_and_checkpoint_denominators_are_independent(self):
        first, second = self.root / "first", self.root / "second"
        self.write(first)
        self.write(first, "checkpoint_fields.parquet")
        self.write(second)
        paths = coverage.discover([self.root, first])
        self.assertEqual(len(paths), 2)
        report = coverage.summarize(paths, 2)
        main = report["tables"]["fields"]
        cp = report["tables"]["checkpoint_fields"]
        self.assertTrue(report["complete"])
        self.assertEqual((main["rows"], main["typed_rows"], main["multi_value_rows"]), (10, 8, 2))
        self.assertEqual(main["typed_fraction"], 0.8)
        self.assertEqual((cp["exports_with_table"], cp["rows"], cp["typed_rows"]), (1, 5, 4))

    def test_source_swaps_cannot_combine_tables_from_different_exports(self):
        self.write(self.root)
        count = coverage.count_table
        for name in ("fields.parquet", "manifest.json", "checkpoint_fields.parquet"):
            def replace(path):
                result = count(path)
                if path.name == "fields.parquet":
                    if name == "checkpoint_fields.parquet":
                        pq.write_table(read_parquet(path), self.root / name)
                    else:
                        src = self.root / name
                        staging = self.root / "replacement"
                        staging.write_bytes(src.read_bytes())
                        staging.replace(src)
                return result

            with self.subTest(name=name), mock.patch.object(coverage, "count_table", replace):
                report = coverage.summarize([self.root], 1)
                self.assertFalse(report["complete"])
                self.assertEqual(report["tables"]["fields"]["rows"], 0)
                self.assertIn("changed", report["errors"][0]["error"])

    def test_inaccessible_checkpoint_excludes_the_whole_export(self):
        self.write(self.root)
        self.write(self.root, "checkpoint_fields.parquet")
        with denied_stat(self.root / "checkpoint_fields.parquet"):
            report = coverage.summarize([self.root], 1)
        self.assertFalse(report["complete"])
        self.assertIn("Permission denied", report["errors"][0]["error"])
        self.assertEqual(report["tables"]["fields"]["rows"], 0)

    def test_export_leftovers_beside_an_export_are_not_counted(self):
        """`vrfkit export` siblings are not exports, and the report says so."""
        self.write(self.root / "pub2")
        self.write(self.root / ".pub2.vrfkit-previous-4242-7")
        staging = self.root / ".pub2.vrfkit-staging-55396-0"
        staging.mkdir()
        (staging / "fields.parquet").write_bytes(b"PAR1 no footer")
        expected_skipped = [str((self.root / name).resolve()) for name in (
            ".pub2.vrfkit-previous-4242-7", ".pub2.vrfkit-staging-55396-0")]

        previous = self.root / ".pub2.vrfkit-previous-4242-7"
        self.assertEqual(coverage.discover([previous]), [previous.resolve()])
        self.assertEqual(coverage.discover([self.root]), [(self.root / "pub2").resolve()])
        code, output, _ = run_cli(coverage.main, self.root, "--jobs", "1")
        report = json.loads(output)
        self.assertEqual(code, 0)
        self.assertEqual(report["export_count"], 1)
        self.assertEqual(report["tables"]["fields"]["rows"], 5)
        self.assertEqual(report["skipped_generated_dirs"], expected_skipped)

    def test_a_parent_holding_only_leftovers_is_an_error_that_counts_them(self):
        self.write(self.root / ".pub2.vrfkit-previous-4242-7")
        with self.assertRaisesRegex(ValueError, r"no direct child exports.*1 "):
            coverage.discover([self.root])

    def test_jobs_are_capped_between_one_and_sixteen_like_the_sibling_tool(self):
        self.write(self.root / "pub")
        for jobs in ("0", "17", "-1"):
            with self.subTest(jobs=jobs):
                code, output, err = run_cli(coverage.main, self.root, "--jobs", jobs)
                self.assertEqual(code, 2)
                self.assertEqual(output, "")
                self.assertIn("jobs must be between 1 and 16", err)
        for jobs in ("1", "16"):
            with self.subTest(jobs=jobs):
                self.assertEqual(run_cli(coverage.main, self.root, "--jobs", jobs)[0], 0)

    def test_bad_export_is_explicit_and_cli_fails(self):
        self.write(self.root / "good")
        broken = self.root / "broken"
        broken.mkdir()
        (broken / "fields.parquet").write_bytes(b"not parquet")
        code, output, _ = run_cli(coverage.main, self.root)
        report = json.loads(output)
        self.assertEqual(code, 1)
        self.assertFalse(report["complete"])
        self.assertEqual(report["successful_exports"], 1)
        self.assertEqual(len(report["errors"]), 1)

    def test_a_table_without_a_manifest_is_a_failed_export(self):
        """vrfkit writes manifest.json last: without it the export may be a
        partial copy whose checkpoint table has not arrived yet."""
        self.write(self.root / "done")
        partial = self.root / "partial"
        self.write(partial)
        (partial / "manifest.json").unlink()
        code, output, _ = run_cli(coverage.main, self.root)
        report = json.loads(output)
        self.assertEqual((code, report["complete"], report["successful_exports"]), (1, False, 1))
        self.assertIn("manifest.json", report["errors"][0]["error"])

    def test_malformed_manifest_is_a_per_export_failure(self):
        broken = self.root / "broken"
        self.write(broken)
        self.write(self.root / "valid")  # An empty object suffices.
        for raw in (b'{"x":', b'{"a":1,"a":2}', b'{"a":NaN}', b'{"a":1e309}',
                    b"[]", b"null", b'{"a":"\xff"}'):
            with self.subTest(raw=raw):
                (broken / "manifest.json").write_bytes(raw)
                code, output, _ = run_cli(coverage.main, self.root)
                report = json.loads(output)
                self.assertEqual((code, report["complete"], report["successful_exports"]), (1, False, 1))
                self.assertEqual([e["export"] for e in report["errors"]], [str(broken.resolve())])
                self.assertEqual(report["tables"]["fields"]["rows"], 5)

    def test_manifest_without_a_table_counts_as_a_failed_export(self):
        self.write(self.root / "good")
        (self.root / "unrelated").mkdir()
        broken = self.root / "broken"
        broken.mkdir()
        (broken / "manifest.json").write_text("{}", encoding="utf-8")
        for source, good in ((broken, 0), (self.root, 1)):
            with self.subTest(source=source):
                code, output, _ = run_cli(coverage.main, source)
                self.assertEqual(code, 1)
                report = json.loads(output)
                self.assertEqual((report["export_count"], report["successful_exports"]), (good + 1, good))
                self.assertEqual([e["export"] for e in report["errors"]], [str(broken.resolve())])
                self.assertIn("fields.parquet", report["errors"][0]["error"])
                self.assertEqual(report["tables"]["fields"]["rows"], 5 * good)

    def test_unencodable_missing_root_fails_cleanly_on_a_strict_console(self):
        missing = self.root / "\uacb0\uacfc"
        code, output, error = run_cli(coverage.main, missing, encoding="cp1252")
        self.assertEqual((code, output), (2, ""))
        self.assertIn("FAILED: ", error)
        self.assertIn("\\uacb0\\uacfc", error)

    def test_every_column_overlap_combination_is_counted_once(self):
        path = self.root / "combinations.parquet"
        pq.write_table(pa.table({
            "value_i64": pa.array([0 if mask & 1 else None for mask in range(16)], type=pa.int64()),
            "value_f64": pa.array([0.0 if mask & 2 else None for mask in range(16)], type=pa.float64()),
            "value_bool": pa.array([False if mask & 4 else None for mask in range(16)], type=pa.bool_()),
            "value_str": pa.array(["" if mask & 8 else None for mask in range(16)]).dictionary_encode(),
        }), path)
        counts = coverage.count_table(path)
        self.assertEqual((counts["rows"], counts["typed_rows"], counts["multi_value_rows"]), (16, 15, 11))

    def test_dictionary_null_word_is_neither_a_value_nor_an_overlap(self):
        self.write(self.root)
        path = self.root / "fields.parquet"
        with pq.ParquetFile(path) as reader:
            table = reader.read(columns=list(coverage.VALUE_COLUMNS))
        # Parquet cannot write a null dictionary word. Supply it at the batch boundary.
        words = pa.DictionaryArray.from_arrays([1, None, 0, 1, 0], ["", None])
        table = table.set_column(table.schema.get_field_index("value_str"), "value_str", words)
        with mock.patch.object(pq.ParquetFile, "iter_batches", return_value=table.to_batches()):
            self.assertEqual(coverage.count_table(path),
                             dict(rows=5, typed_rows=4, untyped_rows=1, multi_value_rows=1))

    def test_discovery_permission_error_is_an_input_failure(self):
        with mock.patch.object(Path, "iterdir", side_effect=PermissionError("denied")):
            code, output, error = run_cli(coverage.main, str(self.root))
        self.assertEqual((code, output), (2, ""))
        self.assertIn("FAILED: denied", error)

    def test_an_unexpected_failure_cancels_the_queued_scans(self):
        calls = []

        def scan(directory, *args):
            calls.append(directory)
            if len(calls) == 1:
                raise RuntimeError("scanner broke")
            time.sleep(0.2)
            raise RuntimeError("scanner broke")

        exports = [self.tmp() for _ in range(6)]
        with mock.patch.object(coverage, "count_export", scan), self.assertRaisesRegex(RuntimeError, "scanner broke"):
            coverage.summarize(exports, 1)
        # The one running when the failure surfaced may finish; the rest never start.
        self.assertLessEqual(len(calls), 2)

    def test_output_write_error_is_a_controlled_failure(self):
        self.write(self.root / "pub")
        stderr = io.StringIO()
        with mock.patch.object(sys, "stdout", FullDiskStdout()), mock.patch.object(sys, "stderr", stderr):
            code = coverage.main([str(self.root)])
        self.assertEqual((code, stderr.getvalue()), (2, "FAILED: disk full\n"))

    def test_duplicate_value_columns_are_per_export_errors_even_without_rows(self):
        self.write(self.root / "good")
        self.write(self.root / "bad")
        path = self.root / "bad" / "fields.parquet"
        table = read_parquet(path)
        for count in (0, table.num_rows):
            rows = table.slice(0, count)
            pq.write_table(rows.append_column("value_str", rows["value_str"]), path)
            code, out, _ = run_cli(coverage.main, self.root, "--jobs", "1")
            self.assertEqual(code, 1)
            result = json.loads(out)
            self.assertEqual(result["tables"]["fields"]["rows"], 5)
            self.assertEqual(result["successful_exports"], 1)
            self.assertIn("value_str", result["errors"][0]["error"])

    def test_empty_table_has_unknown_fraction_and_schema_is_required(self):
        empty = self.root / "fields.parquet"
        (self.root / "manifest.json").write_text("{}", encoding="utf-8")
        pq.write_table(pa.table({name: pa.array([], type=pa.int64())
                                for name in coverage.VALUE_COLUMNS}), empty)
        self.assertEqual(coverage.count_table(empty)["rows"], 0)
        report = coverage.summarize([self.root], 1)
        self.assertTrue(report["complete"])
        self.assertIsNone(report["tables"]["fields"]["typed_fraction"])
        self.assertIsNone(report["tables"]["checkpoint_fields"]["typed_fraction"])
        pq.write_table(pa.table({"different": [1]}), empty)
        with self.assertRaisesRegex(ValueError, "missing value columns"):
            coverage.count_table(empty)
