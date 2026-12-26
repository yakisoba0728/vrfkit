"""Focused behavior checks for the raw/untyped priority catalog."""
from __future__ import annotations

import io
import json
import os
import sqlite3
import sys
import time
import tempfile
from contextlib import closing
from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import DEEP_JSON, TempDirTestCase, refused_symlink, run_cli
import summarize_unresolved_fields as priority


SCHEMA = pa.schema([
    pa.field("group_path", pa.string(), nullable=False), pa.field("field_name", pa.string()),
    pa.field("compatible_checksum", pa.uint32()), pa.field("bit_count", pa.uint32(), nullable=False),
    pa.field("raw_bits", pa.binary()), pa.field("value_i64", pa.int64()), pa.field("value_f64", pa.float64()),
    pa.field("value_bool", pa.bool_()), pa.field("value_str", pa.string()),
])


def field(group: str, name: str | None, checksum: int | None, bits: int, raw: bytes | None, **values: object) -> dict:
    result = {"group_path": group, "field_name": name, "compatible_checksum": checksum, "bit_count": bits,
              "raw_bits": raw, "value_i64": None, "value_f64": None, "value_bool": None, "value_str": None}
    result.update(values)
    return result


def fail_replace_once(target: Path, message: str):
    """Make os.replace fail once for one final target, then delegate."""
    real_replace, wanted, failed = os.replace, target.resolve(), False

    def replace(source, destination):
        nonlocal failed
        if not failed and Path(destination).resolve() == wanted:
            failed = True
            raise OSError(message)
        real_replace(source, destination)

    return mock.patch.object(os, "replace", side_effect=replace)


class FullDiskStdout(io.StringIO):
    """A stream that cannot be written to."""

    def write(self, text):
        raise OSError("disk full")


class RawPriorityTests(TempDirTestCase):
    def test_ambiguous_manifest_is_reported_per_export(self):
        root = self.tmp() / "one"
        self.write_export(root, [])
        cases = (
            ('{"replay_build":"A","replay_build":"B"}', "duplicate JSON key"),
            ('{"replay_build":"A","bad":NaN}', "nonfinite JSON value"),
            ('{"replay_build":"A","bad":1e309}', "nonfinite JSON value"),
            (DEEP_JSON, "nesting is too deep"),
        )
        for raw, reason in cases:
            with self.subTest(raw=raw[:40]):
                (root / "manifest.json").write_text(raw, encoding="utf-8")
                report, catalog = priority.summarize([root])
                self.assertFalse(report["complete"])
                self.assertIn("manifest", report["errors"][0]["error"])
                self.assertIn(reason, report["errors"][0]["error"])
                self.assertEqual(catalog, [])

    def test_utf16_manifest_is_rejected_as_not_utf8(self):
        root = self.tmp() / "one"
        self.write_export(root, [field("/A", "raw", 9, 8, b"\x01")])
        (root / "manifest.json").write_bytes('{"replay_build":"13.05"}'.encode("utf-16"))
        report, catalog = priority.summarize([root])
        self.assertFalse(report["complete"])
        self.assertEqual((report["successful_exports"], report["failed_exports"]), (0, 1))
        self.assertIn("manifest", report["errors"][0]["error"])
        self.assertEqual(report["tables"]["fields"]["physical_rows"], 0)
        self.assertEqual(catalog, [])

    def test_sqlite_startup_error_is_a_controlled_failure(self):
        root = self.tmp()
        self.write_export(root / "one", [])
        with mock.patch.object(sqlite3, "connect", side_effect=sqlite3.OperationalError("disk full")):
            code, _, err = run_cli(priority.main, root / "one", "--output-dir", root / "out")
        self.assertEqual(code, 2)
        self.assertIn("FAILED: disk full", err)
        self.assertFalse((root / "out").exists())

    def test_unencodable_missing_root_has_a_controlled_diagnostic(self):
        missing = self.tmp() / "missing-\uacb0\uacfc"
        code, stdout, stderr = run_cli(
            priority.main, missing, "--output-dir", missing.parent / "out", encoding="cp1252")
        self.assertEqual((code, stdout), (2, ""))
        self.assertTrue(stderr.startswith("FAILED:"), stderr)
        self.assertIn("missing-\\uacb0\\uacfc", stderr)

    def test_an_unexpected_failure_cancels_the_queued_scans(self):
        calls = []

        def scan(directory, *args):
            calls.append(directory)
            if len(calls) == 1:
                raise RuntimeError("scanner broke")
            time.sleep(0.2)
            raise RuntimeError("scanner broke")

        exports = [self.tmp() for _ in range(6)]
        with mock.patch.object(priority, "_scan_export", scan), self.assertRaisesRegex(RuntimeError, "scanner broke"):
            priority.summarize(exports, 1)
        # The one running when the failure surfaced may finish; the rest never start.
        self.assertLessEqual(len(calls), 2)

    def test_stdout_write_error_is_a_controlled_failure(self):
        root = self.tmp()
        self.write_export(root / "one", [field("/A", "raw", 9, 8, b"\x01")])
        stderr = io.StringIO()
        with mock.patch.object(sys, "stdout", FullDiskStdout()), mock.patch.object(sys, "stderr", stderr):
            code = priority.main([str(root / "one"), "--output-dir", str(root / "out"), "--jobs", "1"])
        self.assertEqual((code, stderr.getvalue()), (2, "FAILED: disk full\n"))

    def test_failed_large_merge_rolls_back_and_reports_the_original_error(self):
        shard = self.tmp() / "shard.sqlite"
        with closing(sqlite3.connect(shard)) as source:
            priority._database(source)
            # More than one fetch batch, leaving the old SELECT cursor active.
            source.execute("""
                WITH RECURSIVE rows(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM rows WHERE i < 10000)
                INSERT INTO groups SELECT 'fields','A','p',0,i,0,0,0,1,8,1,1,8,0,0,0,0 FROM rows
            """)
            source.commit()
        with closing(sqlite3.connect(":memory:")) as target:
            priority._database(target)
            target.execute("""CREATE TRIGGER failure BEFORE INSERT ON groups WHEN NEW.field_name = '1'
                              BEGIN SELECT RAISE(ABORT, 'merge failed'); END""")
            with self.assertRaisesRegex(sqlite3.IntegrityError, "merge failed"):
                priority._merge_shard(target, shard, 0)
            self.assertFalse(target.in_transaction)
            self.assertEqual(target.execute("SELECT count(*) FROM groups").fetchone(), (0,))
            self.assertEqual(len(target.execute("PRAGMA database_list").fetchall()), 1)

    def test_manifest_or_table_replaced_during_scan_discards_its_shard(self):
        scan = priority._scan_table
        for name in ("manifest.json", "fields.parquet", "checkpoint_fields.parquet"):
            with self.subTest(name=name):
                root = self.tmp() / "one"
                self.write_export(root, [field("/A", "raw", 9, 8, b"\1")])

                def swap(*args):
                    counts = scan(*args)
                    replacement = root / "replacement"
                    replacement.write_bytes((root / "fields.parquet").read_bytes())
                    replacement.replace(root / name)
                    return counts

                with mock.patch.object(priority, "_scan_table", side_effect=swap):
                    report, catalog = priority.summarize([root])
                self.assertFalse(report["complete"])
                self.assertEqual(catalog, [])
                self.assertIn("changed", report["errors"][0]["error"])

    def write_export(self, directory: Path, rows: list[dict], checkpoint: list[dict] | None = None,
                     build: str = "13.05", schema: pa.Schema = SCHEMA) -> None:
        directory.mkdir(parents=True)
        (directory / "manifest.json").write_text(json.dumps({"replay_build": build}), encoding="utf-8")
        pq.write_table(pa.Table.from_pylist(rows, schema=schema), directory / "fields.parquet")
        if checkpoint is not None:
            pq.write_table(pa.Table.from_pylist(checkpoint, schema=schema), directory / "checkpoint_fields.parquet")

    def test_only_all_null_values_are_untyped_and_keys_keep_width_checksum_and_nulls(self):
        rows = [
            field("/A", "zero", 7, 8, b"\0", value_i64=0),
            field("/A", "false", 7, 8, b"\0", value_bool=False),
            field("/A", "raw", 7, 8, b"\x01"),
            field("/A", "raw", 7, 9, b"\x01\0"),
            field("/A", None, None, 3, b"\x05"),
            field("/A", None, None, 3, b"\x01"),
        ]
        td = self.tmp()
        root = td / "one"
        self.write_export(root, rows, checkpoint=[field("/A", "raw", 7, 4, b"\x03")])
        report, catalog = priority.summarize(priority.discover([root]))
        self.assertEqual(report["tables"]["fields"]["physical_rows"], 6)
        self.assertEqual(report["tables"]["fields"]["typed_rows"], 2)
        self.assertEqual(report["tables"]["fields"]["untyped_rows"], 4)
        self.assertEqual(report["tables"]["fields"]["untyped_declared_bit_sum"], 23)
        self.assertEqual(report["tables"]["fields"]["untyped_preserved_raw_bit_sum"], 23)
        raw = [entry for entry in catalog if entry["table"] == "fields" and entry["field_name"] == "raw"]
        self.assertEqual([(entry["physical_untyped_rows"], entry["declared_bit_sum"]) for entry in raw], [(2, 17)])
        unnamed = next(entry for entry in catalog if entry["table"] == "fields" and entry["field_name"] is None)
        self.assertEqual((unnamed["compatible_checksum"], unnamed["physical_untyped_rows"], unnamed["declared_bit_sum"]), (None, 2, 6))
        self.assertEqual(report["tables"]["checkpoint_fields"]["untyped_rows"], 1)

    def test_storage_types_cannot_alias_distinct_catalog_keys(self):
        td = self.tmp()
        for index, kind, value in ((0, pa.binary(), b"/A"), (1, pa.int32(), 5),
                                   (2, pa.int64(), -1), (2, pa.uint64(), 1 << 50),
                                   (2, pa.bool_(), True), (2, pa.float64(), 1.5),
                                   (2, pa.string(), "42")):
            name = SCHEMA.names[index]
            with self.subTest(name=name, kind=kind):
                root = td / (name + str(index) + str(kind))
                row = field("/A", "raw", 1, 8, b"\x01")
                row[name] = value
                self.write_export(root, [row], schema=SCHEMA.set(index, pa.field(name, kind)))
                report, catalog = priority.summarize([root])
                self.assertFalse(report["complete"])
                self.assertEqual(catalog, [])
                self.assertIn(name, report["errors"][0]["error"])

    def test_ambiguous_columns_are_a_per_export_error_even_on_an_empty_table(self):
        for empty in (False, True):
            for name in ("value_bool", "field_name", "bit_count", "compatible_checksum"):
                with self.subTest(empty=empty, name=name):
                    d = self.tmp() / name
                    rows = [] if empty else [field("/A", "raw", 9, 8, b"\x01")]
                    self.write_export(d, rows)
                    table = pa.Table.from_pylist(rows, schema=SCHEMA)
                    pq.write_table(table.append_column(name, table[name]), d / "fields.parquet")
                    report, catalog = priority.summarize([d])
                    self.assertFalse(report["complete"])
                    self.assertEqual(catalog, [])
                    self.assertIn(name, report["errors"][0]["error"])

    def test_one_set_query_reads_file_ids_and_reuses_paths(self):
        td = self.tmp()
        rows = [field("/A", str(i), i, 8, b"\x01") for i in range(30)]
        exports = [td / (name + "_\uacb0\uacfc,1") for name in ("z", "a", "b")]
        for d in exports:
            self.write_export(d, rows)
        original = priority._catalog
        queries = []

        def counted(connection, *args):
            connection.set_trace_callback(queries.append)
            return original(connection, *args)

        with mock.patch.object(priority, "_catalog", counted):
            report, catalog = priority.summarize([*exports, exports[0]], jobs=2)
        self.assertTrue(report["complete"])
        self.assertEqual(len(catalog), len(rows))
        self.assertEqual(sum(q.lstrip().upper().startswith("SELECT") for q in queries), 1)
        expected = sorted(str(d.resolve()) for d in exports)
        self.assertEqual(len({id(p) for entry in catalog for p in entry["impacted_export_ids"]}), 3)
        for entry in catalog:
            self.assertEqual(entry["impacted_export_ids"], expected)
            self.assertEqual(entry["physical_untyped_rows"], 4)

    def test_transient_checkpoint_exists_false_still_scans_the_snapshot(self):
        root = self.tmp() / "one"
        self.write_export(root, [field("/A", "typed", 7, 8, b"\x01", value_i64=0)],
                          checkpoint=[field("/A", "raw", 7, 4, b"\x03")])
        checkpoint = root / "checkpoint_fields.parquet"
        exists = Path.exists

        def transient(path):
            return False if path == checkpoint else exists(path)

        with mock.patch.object(Path, "exists", transient):
            report, catalog = priority.summarize([root])

        self.assertTrue(report["complete"], report["errors"])
        self.assertEqual(report["tables"]["checkpoint_fields"]["untyped_rows"], 1)
        detail = report["provenance"][0]["tables"]["checkpoint_fields"]
        self.assertTrue(detail["present"])
        self.assertEqual(detail["parquet_size_bytes"], checkpoint.stat().st_size)
        self.assertEqual([entry["table"] for entry in catalog], ["checkpoint_fields"])

    def test_missing_checkpoint_remains_optional(self):
        root = self.tmp() / "one"
        self.write_export(root, [field("/A", "raw", 9, 8, b"\x01")])
        report, catalog = priority.summarize([root])
        self.assertTrue(report["complete"], report["errors"])
        self.assertEqual(report["provenance"][0]["tables"]["checkpoint_fields"], {"present": False})
        self.assertEqual(report["tables"]["checkpoint_fields"]["physical_rows"], 0)
        self.assertEqual([entry["table"] for entry in catalog], ["fields"])

    def test_repeated_physical_rows_and_impacted_files_are_separate(self):
        rows = [field("/A", "raw", 9, 8, b"\x01"), field("/A", "raw", 9, 8, b"\x02")]
        parent = self.tmp()
        self.write_export(parent / "one", rows)
        self.write_export(parent / "two", rows)
        _report, catalog = priority.summarize(priority.discover([parent]))
        entry = next(item for item in catalog if item["table"] == "fields")
        self.assertEqual((entry["physical_untyped_rows"], entry["preserved_raw_bit_sum"], entry["impacted_file_count"]), (4, 32, 2))
        self.assertEqual([Path(item).name for item in entry["impacted_export_ids"]], ["one", "two"])

    def test_literal_nul_and_null_key_remain_distinct(self):
        td = self.tmp()
        root = td / "one"
        self.write_export(root, [field("/A", "", 0, 1, b"\0"), field("/A", None, None, 1, b"\0")])
        _report, catalog = priority.summarize([root], jobs=2)
        self.assertEqual({(item["field_name"], item["compatible_checksum"]) for item in catalog}, {("", 0), (None, None)})

    def test_bit_count_must_be_uint32_and_non_null(self):
        td = self.tmp()
        root = td / "bad"
        root.mkdir()
        (root / "manifest.json").write_text('{"replay_build":"13.05"}', encoding="utf-8")
        fields = list(SCHEMA)
        fields[3] = pa.field("bit_count", pa.int64())
        bad = pa.schema(fields)
        pq.write_table(pa.Table.from_pylist([field("/A", "raw", None, 1, b"\0")], schema=bad), root / "fields.parquet")
        report, _catalog = priority.summarize([root])
        self.assertFalse(report["complete"])
        self.assertIn("bit_count must be uint32", report["errors"][0]["error"])

    def test_export_leftovers_beside_an_export_are_not_counted(self):
        """A `previous` sibling carries its own manifest, so only discovery
        can skip it."""
        rows = [field("/A", "raw", 9, 8, b"\x01")]
        with tempfile.TemporaryDirectory() as td, tempfile.TemporaryDirectory() as out:
            parent = Path(td)
            self.write_export(parent / "pub2", rows)
            self.write_export(parent / ".pub2.vrfkit-previous-4242-7", rows)
            staging = parent / ".pub2.vrfkit-staging-55396-0"
            staging.mkdir()
            (staging / "fields.parquet").write_bytes(b"PAR1 no footer")
            expected_skipped = [str((parent / name).resolve()) for name in (
                ".pub2.vrfkit-previous-4242-7", ".pub2.vrfkit-staging-55396-0")]

            self.assertEqual(priority.discover([parent]), [(parent / "pub2").resolve()])
            code = priority.main([str(parent), "--output-dir", out, "--jobs", "1"])
            summary = json.loads((Path(out) / "raw_untyped_summary.json").read_text(encoding="utf-8"))
        self.assertEqual(code, 0)
        self.assertEqual(summary["export_count"], 1)
        self.assertEqual(summary["tables"]["fields"]["physical_rows"], 1)
        self.assertEqual(summary["skipped_generated_dirs"], expected_skipped)

    def test_both_reports_are_replaced_atomically_with_lf_line_endings(self):
        """Through atomic_io, LF on every platform (not CRLF on Windows)."""
        with tempfile.TemporaryDirectory() as td, tempfile.TemporaryDirectory() as out:
            parent = Path(td)
            self.write_export(parent / "one", [field("/A", "raw", 9, 8, b"\x01")])
            code = priority.main([str(parent), "--output-dir", out, "--jobs", "1"])
            names = sorted(path.name for path in Path(out).iterdir())
            reports = {name: (Path(out) / name).read_bytes() for name in names}
        self.assertEqual(code, 0)
        self.assertEqual(names, ["raw_untyped_catalog.json", "raw_untyped_summary.json"])
        for name, data in reports.items():
            with self.subTest(name=name):
                self.assertIn(b"\n", data)
                self.assertNotIn(b"\r\n", data)

    def test_output_dir_matching_or_under_an_input_export_is_refused(self):
        root = self.tmp()
        export = root / "one"
        self.write_export(export, [field("/A", "raw", 9, 8, b"\x01")])
        before = {path.name: path.read_bytes() for path in export.iterdir()}
        alias = root / "alias"
        cases = {
            "equal": export,
            "inside": export / "nested",
            "missing-parent": root / "missing" / ".." / "one",
            "symlink": alias,
        }
        with refused_symlink(alias, export, "resolve", directory=True):
            for label, out in cases.items():
                with self.subTest(label=label):
                    code, stdout, stderr = run_cli(priority.main, export, "--output-dir", out, "--jobs", "1")
                    self.assertEqual((code, stdout), (2, ""))
                    self.assertTrue(stderr.startswith("FAILED:"), stderr)
                    self.assertEqual({path.name: path.read_bytes() for path in export.iterdir()}, before)
                    self.assertFalse((root / "missing").exists())

    def test_publish_failure_restores_the_pair_or_leaves_neither_report(self):
        root = self.tmp()
        inputs = root / "inputs"
        good = inputs / "good"
        self.write_export(good, [field("/A", "raw", 9, 8, b"\x01")])
        self.write_export(inputs / "bad", [field("/A", "bad", 9, None, b"\x01", value_i64=1)],
                          schema=SCHEMA.set(3, pa.field("bit_count", pa.uint32())))
        names = ("raw_untyped_summary.json", "raw_untyped_catalog.json")
        old = {names[0]: b'{"complete":  true}\n', names[1]: b'{"entries": []}\n'}
        for source, prior in ((good, {}), (good, old), (inputs, old)):
            for target in names:
                with self.subTest(source=source.name, prior=bool(prior), target=target):
                    out = self.tmp()
                    for name, data in prior.items():
                        (out / name).write_bytes(data)
                    with fail_replace_once(out / target, f"cannot replace {target}: in use"):
                        code, stdout, stderr = run_cli(
                            priority.main, source, "--output-dir", out, "--jobs", "1")
                    self.assertEqual((code, stdout), (2, ""))
                    self.assertTrue(stderr.startswith("FAILED:"), stderr)
                    self.assertIn(target, stderr)
                    self.assertEqual({p.name: p.read_bytes() for p in out.iterdir()}, prior)

    def test_malformed_rows_publish_partial_pair_with_evidence_and_exit_one(self):
        root = self.tmp()
        inputs = root / "inputs"
        good, bad = inputs / "good", inputs / "bad"
        self.write_export(good, [field("/A", "raw", 9, 8, b"\x01")])
        self.write_export(bad, [field("/A", "bad", 9, None, b"\x01", value_i64=1)],
                          schema=SCHEMA.set(3, pa.field("bit_count", pa.uint32())))
        out = root / "out"
        out.mkdir()
        names = ("raw_untyped_summary.json", "raw_untyped_catalog.json")
        for name in names:
            (out / name).write_bytes(b"stale\n")

        code, stdout, stderr = run_cli(priority.main, inputs, "--output-dir", out, "--jobs", "1")

        self.assertEqual((code, stderr), (1, ""))
        summary = json.loads((out / names[0]).read_text(encoding="utf-8"))
        catalog = json.loads((out / names[1]).read_text(encoding="utf-8"))
        self.assertFalse(summary["complete"])
        self.assertEqual((summary["successful_exports"], summary["failed_exports"]), (1, 1))
        self.assertEqual([Path(item["export"]).resolve() for item in summary["errors"]], [bad.resolve()])
        self.assertIn("bit_count contains null values", summary["errors"][0]["error"])
        self.assertEqual(summary["tables"]["fields"]["physical_rows"], 1)
        self.assertEqual([Path(item).resolve() for item in catalog["entries"][0]["impacted_export_ids"]],
                         [good.resolve()])
        self.assertFalse(json.loads(stdout)["complete"])
        self.assertEqual(sorted(path.name for path in out.iterdir()), sorted(names))

    def test_a_parent_holding_only_leftovers_is_an_error_that_counts_them(self):
        parent = self.tmp()
        self.write_export(parent / ".pub2.vrfkit-previous-4242-7", [field("/A", "raw", 9, 8, b"\x01")])
        with self.assertRaisesRegex(priority.InputError, r"no direct child exports.*1 "):
            priority.discover([parent])

    def test_manifest_without_a_table_counts_as_a_failed_export(self):
        root = self.tmp()
        parent = root / "inputs"
        self.write_export(parent / "good", [field("/A", "raw", 9, 8, b"\x01")])
        broken = parent / "broken"
        broken.mkdir()
        (broken / "manifest.json").write_text('{"replay_build":"13.05"}', encoding="utf-8")
        for source, good in ((broken, 0), (parent, 1)):
            with self.subTest(source=source):
                out = root / "out"
                code, stdout, stderr = run_cli(priority.main, source, "--output-dir", out, "--jobs", "1")
                self.assertEqual((code, stderr), (1, ""))
                self.assertFalse(json.loads(stdout)["complete"])
                summary = json.loads((out / "raw_untyped_summary.json").read_text(encoding="utf-8"))
                self.assertEqual((summary["export_count"], summary["successful_exports"]), (good + 1, good))
                self.assertEqual([Path(e["export"]) for e in summary["errors"]], [broken.resolve()])
                self.assertIn("required fields.parquet is missing", summary["errors"][0]["error"])
                self.assertEqual(summary["tables"]["fields"]["physical_rows"], good)

    def test_missing_fields_or_required_schema_is_an_error(self):
        td = self.tmp()
        root = td / "bad"
        root.mkdir()
        (root / "manifest.json").write_text('{"replay_build":"13.05"}', encoding="utf-8")
        pq.write_table(pa.table({"group_path": ["/A"]}), root / "fields.parquet")
        report, _catalog = priority.summarize([root])
        self.assertFalse(report["complete"])
        self.assertEqual(report["failed_exports"], 1)
        self.assertIn("missing required columns", report["errors"][0]["error"])
        with self.assertRaises(priority.InputError):
            priority.discover([td / "does-not-exist"])

    def test_bad_raw_byte_length_is_visible_without_reclassifying_the_row(self):
        td = self.tmp()
        root = td / "one"
        self.write_export(root, [field("/A", "bad", None, 9, b"\x01")])
        report, _catalog = priority.summarize([root])
        self.assertEqual(report["tables"]["fields"]["untyped_rows"], 1)
        self.assertEqual(report["tables"]["fields"]["untyped_wrong_raw_length_rows"], 1)

    def test_string_raw_bits_is_not_binary_evidence(self):
        root = self.tmp() / "one"
        schema = SCHEMA.set(4, pa.field("raw_bits", pa.string()))
        self.write_export(root, [field("/A", "raw", 9, 8, "a")], schema=schema)
        report, catalog = priority.summarize([root])
        self.assertFalse(report["complete"])
        self.assertEqual((report["successful_exports"], report["failed_exports"]), (0, 1))
        self.assertEqual([Path(item["export"]).resolve() for item in report["errors"]], [root.resolve()])
        self.assertIn("raw_bits", report["errors"][0]["error"])
        totals = report["tables"]["fields"]
        self.assertEqual({name: totals[name] for name in priority.TOTALS}, dict.fromkeys(priority.TOTALS, 0))
        self.assertEqual(catalog, [])

    def test_binary_raw_bits_families_still_count_as_preserved(self):
        td = self.tmp()
        for label, raw_type in (("binary", pa.binary()), ("large", pa.large_binary()),
                                ("fixed", pa.binary(1)), ("dictionary", pa.dictionary(pa.int32(), pa.binary()))):
            with self.subTest(raw_type=label):
                root = td / label
                schema = SCHEMA.set(4, pa.field("raw_bits", raw_type))
                self.write_export(root, [field("/A", "raw", 9, 8, b"\x01")], schema=schema)
                report, catalog = priority.summarize([root])
                self.assertTrue(report["complete"], report["errors"])
                totals = report["tables"]["fields"]
                self.assertEqual((totals["untyped_preserved_raw_rows"], totals["untyped_preserved_raw_bit_sum"]), (1, 8))
                self.assertEqual(catalog[0]["preserved_raw_rows"], 1)

    def test_maximum_uint32_bit_count_cannot_wrap_to_a_zero_byte_payload(self):
        td = self.tmp()
        root = td / "one"
        width = (1 << 32) - 1
        self.write_export(root, [field("/A", "huge", None, width, raw) for raw in (b"", None, None)])
        report, catalog = priority.summarize([root])
        totals = report["tables"]["fields"]
        self.assertEqual(totals["untyped_wrong_raw_length_rows"], 1)
        self.assertEqual(totals["untyped_declared_bit_sum"], 3 * width)
        self.assertEqual(totals["untyped_missing_declared_bit_sum"], 2 * width)
        self.assertEqual(catalog[0]["missing_declared_bit_sum"], 2 * width)

    def test_missing_nonempty_and_zero_bit_markers_are_not_preserved_raw(self):
        rows = [field("/A", "missing", None, 8, None), field("/A", "zero-null", None, 0, None),
                field("/A", "zero-empty", None, 0, b""), field("/A", "preserved", None, 8, b"\x01")]
        td = self.tmp()
        root = td / "one"
        self.write_export(root, rows)
        report, catalog = priority.summarize([root])
        totals = report["tables"]["fields"]
        self.assertEqual((totals["untyped_declared_bit_sum"], totals["untyped_preserved_raw_bit_sum"]), (16, 8))
        self.assertEqual((totals["untyped_missing_raw_nonempty_rows"], totals["untyped_missing_declared_bit_sum"]), (1, 8))
        self.assertEqual(totals["untyped_zero_bit_marker_rows"], 2)
        self.assertEqual(report["top_preserved_raw"][0]["field_name"], "preserved")
        missing = next(item for item in catalog if item["field_name"] == "missing")
        self.assertEqual((missing["preserved_raw_bit_sum"], missing["missing_declared_bit_sum"]), (0, 8))

    def test_typed_only_batches_keep_counts_without_catalog_rows(self):
        rows = [field("/A", "typed", 7, 8, b"\x01", value_i64=0),
                field("/A", "typed", 7, 8, b"\x02", value_str="")]
        td = self.tmp()
        root = td / "one"
        self.write_export(root, rows)
        with mock.patch.object(priority, "BATCH_SIZE", 1):
            report, catalog = priority.summarize([root])
        totals = report["tables"]["fields"]
        self.assertEqual((totals["physical_rows"], totals["typed_rows"], totals["untyped_rows"]), (2, 2, 0))
        detail = report["provenance"][0]["tables"]["fields"]["counts"]
        self.assertEqual(detail, {name: totals[name] for name in priority.TOTALS})
        self.assertEqual(catalog, [])

    def test_null_bit_count_on_a_typed_row_is_still_an_error(self):
        schema = SCHEMA.set(3, pa.field("bit_count", pa.uint32()))
        td = self.tmp()
        root = td / "one"
        self.write_export(root, [field("/A", "typed", None, None, b"\x01", value_i64=1)], schema=schema)
        report, _catalog = priority.summarize([root])
        self.assertFalse(report["complete"])
        self.assertIn("bit_count contains null values", report["errors"][0]["error"])

    def test_batch_boundaries_do_not_change_grouping_order_or_impacted_files(self):
        rows = [
            field("/B", "b", 2, 8, b"\x01"), field("/A", "a", 1, 8, b"\x01"),
            field("/A", "a", 1, 8, b"\x02"), field("/B", "b", 2, 8, b"\x03"),
            field("/A", None, None, 8, None), field("/A", "", 0, 0, b""),
        ]
        td = self.tmp()
        self.write_export(td / "one", rows)
        self.write_export(td / "two", rows)
        exports = priority.discover([td])
        with mock.patch.object(priority, "BATCH_SIZE", len(rows)):
            expected = priority.summarize(exports)
        with mock.patch.object(priority, "BATCH_SIZE", 2):
            actual = priority.summarize(exports)
        self.assertEqual(actual, expected)
        report, catalog = actual
        self.assertEqual([(entry["group_path"], entry["field_name"]) for entry in catalog],
                         [("/A", "a"), ("/B", "b"), ("/A", ""), ("/A", None)])
        for entry in catalog:
            self.assertEqual(entry["impacted_file_count"], 2)
            self.assertEqual([Path(item).name for item in entry["impacted_export_ids"]], ["one", "two"])
        self.assertEqual(report["tables"]["fields"]["untyped_rows"], 12)

    def test_group_buffer_retains_dictionary_keys_and_nulls_across_distinct_row_groups(self):
        root = self.tmp()
        entries = [field(group, name, checksum, 8, b"X")
                   for group, name, checksum in (("/B", "b", 8), ("/A", "a", 1),
                                                 ("/A", "a", 1), ("/B", None, None))] * 4
        self.write_export(root / "one", entries)
        table = pa.Table.from_pylist(entries, schema=SCHEMA)
        for name in ("field_name", "group_path"):
            table = table.set_column(table.schema.get_field_index(name), name, table[name].dictionary_encode())
        pq.write_table(table, root / "one" / "fields.parquet", row_group_size=2)
        with mock.patch.object(priority, "BATCH_SIZE", 2):
            report, catalog = priority.summarize([root / "one"])
            with mock.patch.object(priority, "GROUP_BUFFER_BYTES", 1):
                self.assertEqual(priority.summarize([root / "one"]), (report, catalog))
        self.assertTrue(report["complete"])
        self.assertEqual([(x["field_name"], x["physical_untyped_rows"]) for x in catalog],
                         [("a", 8), (None, 4), ("b", 4)])

    def test_dictionary_encoded_and_nullable_columns_match_plain_columns(self):
        dictionary = pa.dictionary(pa.int32(), pa.string())
        schema = (SCHEMA.set(0, pa.field("group_path", dictionary))
                  .set(1, pa.field("field_name", dictionary)).set(8, pa.field("value_str", dictionary)))
        rows = [field("/A", "raw", 7, 8, b"\x01"), field("/A", None, None, 3, b"\x05"),
                field("/B", "typed", 7, 8, b"\x01", value_str="x")]
        td = self.tmp()
        self.write_export(td / "plain", rows)
        self.write_export(td / "dict", rows, schema=schema)
        plain_report, plain_catalog = priority.summarize([td / "plain"])
        dict_report, dict_catalog = priority.summarize([td / "dict"])
        self.assertEqual(dict_report["tables"], plain_report["tables"])
        self.assertEqual(
            [{key: value for key, value in entry.items() if key != "impacted_export_ids"} for entry in dict_catalog],
            [{key: value for key, value in entry.items() if key != "impacted_export_ids"} for entry in plain_catalog])
        self.assertEqual(dict_report["tables"]["fields"]["typed_rows"], 1)
