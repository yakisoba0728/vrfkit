"""JSONL is streamed, byte-preserving for selected cells, and atomic on failure."""

from __future__ import annotations

import io
import json
import math
from pathlib import Path
import sys
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import (TempDirTestCase, denied_listing, denied_stat, linked_output,
                     malformed_manifests, refused_symlink, retained_parquet_readers, run_cli)
import atomic_io
import export_jsonl


class ExportJsonlTests(TempDirTestCase):
    def fixture(self, table=None, *, name="fields", row_group_size=2):
        root = self.tmp()
        export = root / "export"
        export.mkdir()
        if table is None:
            table = pa.table({"ordinal": pa.array([0, 1, 2, 3, 4], type=pa.uint64())})
        pq.write_table(table, export / f"{name}.parquet", row_group_size=row_group_size)
        return root, export, root / "rows.jsonl"

    def read_lines(self, output):
        return [json.loads(line) for line in output.read_text(encoding="utf-8").splitlines()]

    def test_values_keep_raw_null_empty_unicode_and_exact_integer_tokens(self):
        table = pa.table({
            "raw": pa.array([b"\x00\xff\x80", b"", None], type=pa.binary()),
            "name": ["\uc6d0\ubcf8\n\"\\", "", None],
            "enabled": [True, False, None],
            "count": pa.array([2**64 - 1, 0, None], type=pa.uint64()),
            "signed": pa.array([-2**63, 2**63 - 1, None], type=pa.int64()),
            "value": pa.array([-0.0, 1.25, None], type=pa.float32()),
        })
        _, export, output = self.fixture(table)
        result = export_jsonl.export_jsonl(export, output, batch_size=1)
        lines = self.read_lines(output)
        header, rows = lines[0], [line["values"] for line in lines[1:]]
        self.assertEqual(result, {"rows": 3, "columns": 6, "table": "fields.parquet"})
        self.assertEqual(header["type"], "schema")
        self.assertEqual(header["format"], "vrfkit.parquet-jsonl")
        self.assertEqual(header["version"], 1)
        self.assertEqual(header["rows"], 3)
        self.assertEqual(header["columns"][0], {
            "name": "raw", "arrow_type": "binary", "nullable": True, "encoding": "hex",
        })
        self.assertEqual([row["raw"] for row in rows], ["00ff80", "", None])
        self.assertEqual(bytes.fromhex(rows[0]["raw"]), b"\x00\xff\x80")
        self.assertEqual([row["name"] for row in rows], table["name"].to_pylist())
        self.assertEqual([row["count"] for row in rows], [2**64 - 1, 0, None])
        self.assertEqual([row["signed"] for row in rows], [-2**63, 2**63 - 1, None])
        self.assertEqual([row["enabled"] for row in rows], [True, False, None])
        self.assertEqual(math.copysign(1, rows[0]["value"]), -1)
        self.assertEqual(rows[2], {name: None for name in table.column_names})
        self.assertTrue(all(line["type"] == "row" for line in lines[1:]))
        self.assertEqual(len(output.read_bytes().splitlines()), 4)

    def test_dictionary_values_and_fixed_width_binary_use_explicit_encodings(self):
        table = pa.table({
            "label": pa.array(["same", None, "same"]).dictionary_encode(),
            "raw": pa.array([b"\x00\xff", None, b"\xff\x00"], type=pa.binary(2)),
        })
        _, export, output = self.fixture(table)
        export_jsonl.export_jsonl(export, output)
        lines = self.read_lines(output)
        self.assertEqual(lines[0]["columns"][0]["encoding"], "json_string")
        self.assertIn("dictionary", lines[0]["columns"][0]["arrow_type"])
        self.assertEqual(lines[0]["columns"][1]["encoding"], "hex")
        self.assertEqual([line["values"]["label"] for line in lines[1:]], ["same", None, "same"])

    def test_empty_table_still_has_a_complete_schema(self):
        table = pa.Table.from_arrays([pa.array([], type=pa.binary())],
                                    schema=pa.schema([pa.field("raw", pa.binary(), nullable=False)]))
        _, export, output = self.fixture(table)
        self.assertEqual(export_jsonl.export_jsonl(export, output)["rows"], 0)
        lines = self.read_lines(output)
        self.assertEqual(len(lines), 1)
        self.assertFalse(lines[0]["columns"][0]["nullable"])

    def test_null_type_retains_each_row_and_a_declared_null_encoding(self):
        _, export, output = self.fixture(pa.table({"missing": [None, None, None]}))
        export_jsonl.export_jsonl(export, output, batch_size=1)
        lines = self.read_lines(output)
        self.assertEqual(lines[0]["columns"][0]["encoding"], "json_null")
        self.assertEqual([line["values"] for line in lines[1:]], [{"missing": None}] * 3)

    def test_selected_table_and_columns_follow_requested_order(self):
        _, export, output = self.fixture()
        pq.write_table(pa.table({"a": [1, 2], "b": ["one", "two"], "unused": [0, 0]}),
                       export / "actors.parquet")
        code, out, err = run_cli(export_jsonl.main, "--export", export, "--out", output,
                                "--table", "actors.parquet", "--columns", "b", "a",
                                "--batch-size", 1)
        self.assertEqual((code, out, err), (0, "OK: 2 rows, 2 columns\n", ""))
        lines = self.read_lines(output)
        self.assertEqual([col["name"] for col in lines[0]["columns"]], ["b", "a"])
        self.assertEqual(list(lines[1]["values"]), ["b", "a"])
        self.assertEqual([line["values"] for line in lines[1:]],
                         [{"b": "one", "a": 1}, {"b": "two", "a": 2}])

    def test_row_envelope_cannot_collide_with_source_column_names(self):
        _, export, output = self.fixture(pa.table({"type": ["schema"], "values": ["original"]}))
        export_jsonl.export_jsonl(export, output)
        self.assertEqual(self.read_lines(output)[1],
                         {"type": "row", "values": {"type": "schema", "values": "original"}})

    def test_batches_are_written_before_requesting_more_and_readers_close(self):
        _, export, output = self.fixture(row_group_size=2)
        readers, steps, batch_sizes, options = [], [], [], []
        buffer = io.BytesIO()

        class Reader(pq.ParquetFile):
            def __init__(self, *args, **kwargs):
                super().__init__(*args, **kwargs)
                readers.append(self)
                self.pre_buffer = kwargs["pre_buffer"]

            def read(self, *args, **kwargs):
                raise AssertionError("whole-table read is forbidden")

            def iter_batches(self, **kwargs):
                options.append((self.pre_buffer, kwargs))
                for batch in super().iter_batches(**kwargs):
                    steps.append(len(buffer.getvalue().splitlines()))
                    batch_sizes.append(batch.num_rows)
                    yield batch

        with mock.patch.object(pq, "ParquetFile", Reader), mock.patch.object(
                atomic_io, "atomic_write_file", side_effect=lambda path, write: write(buffer)):
            export_jsonl.export_jsonl(export, output, batch_size=2)
        self.assertEqual(options, [(False, {"batch_size": 2, "columns": ["ordinal"], "use_threads": False})])
        self.assertEqual(steps, [1, 3, 5])
        self.assertEqual(batch_sizes, [2, 2, 1])
        self.assertTrue(all(reader.closed for reader in readers))
        lines = [json.loads(line) for line in buffer.getvalue().splitlines()]
        self.assertEqual([line["values"]["ordinal"] for line in lines[1:]], list(range(5)))

    def test_nonfinite_later_rows_fail_atomically_without_printing_values(self):
        for value in (float("nan"), float("inf"), float("-inf")):
            with self.subTest(value=value):
                _, export, output = self.fixture(pa.table({"private": [1.0, 2.0, value]}))
                output.write_text("previous complete file\n", encoding="utf-8")
                code, out, err = run_cli(export_jsonl.main, "--export", export, "--out", output,
                                        "--batch-size", 1)
                self.assertEqual(code, 1)
                self.assertEqual(out, "")
                self.assertEqual(err, "FAILED: non-finite number at row 2, column private\n")
                self.assertEqual(output.read_text(encoding="utf-8"), "previous complete file\n")
                self.assertEqual(list(output.parent.glob("*.tmp")), [])

    def test_midstream_read_failure_keeps_old_output_and_closes_reader(self):
        _, export, output = self.fixture()
        output.write_bytes(b"old")
        real_batches = pq.ParquetFile.iter_batches
        readers = []

        def broken_batches(reader, **kwargs):
            readers.append(reader)
            yield next(real_batches(reader, **kwargs))
            raise OSError("simulated later-page failure")

        with mock.patch.object(pq.ParquetFile, "iter_batches", broken_batches):
            with self.assertRaisesRegex(OSError, "later-page"):
                export_jsonl.export_jsonl(export, output, batch_size=1)
        self.assertEqual(output.read_bytes(), b"old")
        self.assertTrue(all(reader.closed for reader in readers))
        self.assertEqual(list(output.parent.glob("*.tmp")), [])

    def test_cli_reports_arrow_read_and_write_failures_atomically(self):
        _, export, output = self.fixture()
        targets = [(pq.ParquetFile, "iter_batches"), (export_jsonl, "write_block")]
        for target, attribute in targets:
            with self.subTest(attribute=attribute):
                output.write_bytes(b"old")
                error = pa.ArrowNotImplementedError("unsupported Arrow operation")
                with mock.patch.object(target, attribute, side_effect=error):
                    code, out, err = run_cli(export_jsonl.main, "--export", export,
                                             "--out", output)
                self.assertEqual((code, out), (1, ""))
                self.assertEqual(err, "FAILED: unsupported Arrow operation\n")
                self.assertEqual(output.read_bytes(), b"old")
                self.assertEqual(list(output.parent.glob("*.tmp")), [])

    def test_incomplete_batch_iterator_cannot_publish_a_truncated_success(self):
        _, export, output = self.fixture()
        output.write_bytes(b"old")
        real_batches = pq.ParquetFile.iter_batches

        def incomplete_batches(reader, **kwargs):
            yield next(real_batches(reader, **kwargs))

        with mock.patch.object(pq.ParquetFile, "iter_batches", incomplete_batches):
            with self.assertRaisesRegex(ValueError, "row count"):
                export_jsonl.export_jsonl(export, output, batch_size=1)
        self.assertEqual(output.read_bytes(), b"old")

    def test_batch_columns_differing_from_the_selection_do_not_publish(self):
        """A reader returning other or extra columns must not be exported
        positionally under the selected names."""
        _, export, output = self.fixture()
        output.write_bytes(b"old")
        # Every row of the table, so only the column check stands in the way.
        ordinal = pa.array(range(5), type=pa.uint64())
        for batch in (pa.record_batch([ordinal], names=["renamed"]),
                      pa.record_batch([ordinal, ordinal], names=["ordinal", "extra"]),
                      pa.record_batch([pa.array(["raw"] * 5)], names=["ordinal"]),
                      pa.record_batch([ordinal], schema=pa.schema([
                          pa.field("ordinal", pa.uint64(), nullable=False)]))):
            with self.subTest(names=batch.schema.names):
                def other_batches(reader, batch=batch, **kwargs):
                    yield batch

                with mock.patch.object(pq.ParquetFile, "iter_batches", other_batches):
                    with self.assertRaisesRegex(ValueError, "differ from the selected schema"):
                        export_jsonl.export_jsonl(export, output, batch_size=1)
                self.assertEqual(output.read_bytes(), b"old")

    def test_changed_inputs_or_new_replay_destination_do_not_publish(self):
        real_batches = pq.ParquetFile.iter_batches
        stamp = atomic_io.file_stamp
        for change in ("source", "manifest", "header"):
            with self.subTest(change=change):
                _, export, output = self.fixture()
                original = b"previous"
                output.write_bytes(original)
                changed = False

                def batches(reader, **kwargs):
                    nonlocal changed
                    yield from real_batches(reader, **kwargs)
                    changed = True
                    if change == "manifest":
                        (export / "manifest.json").write_text(
                            json.dumps({"source_file": str(output)}), encoding="utf-8")
                    elif change == "header":
                        output.write_bytes(export_jsonl.REPLAY_MAGIC)

                def file_stamp(path):
                    info = stamp(path)
                    if changed and change == "source" and path.name == "fields.parquet":
                        return (*info[:-1], info[-1] + 1)
                    return info

                with mock.patch.object(pq.ParquetFile, "iter_batches", batches), mock.patch.object(
                        atomic_io, "file_stamp", file_stamp):
                    code, out, err = run_cli(export_jsonl.main, "--export", export, "--out", output)
                self.assertEqual((code, out), (1, ""))
                self.assertIn("FAILED:", err)
                self.assertEqual(output.read_bytes(), export_jsonl.REPLAY_MAGIC if change == "header" else original)

    def test_denied_replay_path_is_not_disclosed_on_stderr(self):
        root, export, output = self.fixture()
        replay = root / "private-original.data"
        (export / "manifest.json").write_text(
            json.dumps({"source_file": str(replay)}), encoding="utf-8")
        resolve = Path.resolve

        def denied(path, *args, **kwargs):
            if path == replay:
                raise PermissionError(str(path))
            return resolve(path, *args, **kwargs)

        with mock.patch.object(Path, "resolve", denied):
            code, out, err = run_cli(export_jsonl.main, "--export", export, "--out", output)
        self.assertEqual((code, out), (1, ""))
        self.assertNotIn(replay.name, err)
        self.assertFalse(output.exists())

    def test_table_name_cannot_select_an_alternate_data_stream(self):
        _, export, _ = self.fixture()
        for table in ("F:fields", "innocent:fields", "fields.parquet:alt"):
            with self.subTest(table=table), mock.patch.object(Path, "is_file", return_value=True):
                with self.assertRaisesRegex(ValueError, "within the export"):
                    export_jsonl.table_path(export, table)

    def test_replace_failure_keeps_old_output_and_cleans_temporary_file(self):
        _, export, output = self.fixture()
        output.write_bytes(b"old")
        with mock.patch.object(atomic_io.os, "replace", side_effect=OSError("replace failed")):
            with self.assertRaisesRegex(OSError, "replace failed"):
                export_jsonl.export_jsonl(export, output)
        self.assertEqual(output.read_bytes(), b"old")
        self.assertEqual(list(output.parent.glob("*.tmp")), [])

    def test_invalid_selections_types_and_batch_sizes_do_not_publish(self):
        _, export, output = self.fixture(pa.table({"ok": [1], "nested": [[1, 2]]}))
        output.write_bytes(b"old")
        options = [
            {"columns": ["missing"]}, {"columns": ["ok", "ok"]}, {"columns": []},
            {"columns": ["nested"]}, {"batch_size": 0}, {"batch_size": -1},
            {"batch_size": True}, {"batch_size": 1.5}, {"batch_size": sys.maxsize + 1},
            {"table": "../fields"},
            {"table": "..\\fields"}, {"table": "missing"},
        ]
        for kwargs in options:
            with self.subTest(kwargs=kwargs):
                with self.assertRaises(ValueError):
                    export_jsonl.export_jsonl(export, output, **kwargs)
                self.assertEqual(output.read_bytes(), b"old")
        # Unsupported unselected columns must not block a valid projection.
        self.assertEqual(export_jsonl.export_jsonl(export, output, columns=["ok"])["rows"], 1)

    def test_duplicate_input_names_are_rejected_without_overwriting_rows(self):
        table = pa.Table.from_arrays([pa.array([1]), pa.array([2])], names=["same", "same"])
        _, export, output = self.fixture(table)
        for columns in (None, ["same"]):
            with self.subTest(columns=columns), self.assertRaises(ValueError):
                export_jsonl.export_jsonl(export, output, columns=columns)
        self.assertFalse(output.exists())

    def test_cli_rejects_nonpositive_and_noninteger_batches(self):
        _, export, output = self.fixture()
        for value in ("0", "-1", "1.5", "word", str(sys.maxsize + 1)):
            with self.subTest(value=value), self.assertRaises(SystemExit) as error:
                run_cli(export_jsonl.main, "--export", export, "--out", output,
                        "--batch-size", value)
            self.assertEqual(error.exception.code, 2)
        self.assertFalse(output.exists())

    def test_absent_export_tables_cannot_be_created_as_jsonl_or_directories(self):
        for nested in (True, False):
            with self.subTest(nested=nested):
                _, export, _ = self.fixture()
                reserved = export / "checkpoint_fields.parquet"
                with self.assertRaisesRegex(ValueError, "protected input"):
                    export_jsonl.export_jsonl(export, reserved / "data" if nested else reserved)
                self.assertFalse(reserved.exists())

    def test_export_tables_manifest_and_original_replay_paths_are_protected(self):
        root, export, output = self.fixture()
        other_table = export / "movement.parquet"
        other_table.write_bytes(b"other table")
        upper_table = export / "actors.PARQUET"
        upper_table.write_bytes(b"upper table")
        upper_manifest = export / "MANIFEST.JSON"
        upper_manifest.write_text("{}", encoding="utf-8")
        replay = root / "original.data"
        replay.write_bytes(b"original replay")
        manifest = export / "manifest.json"
        manifest.write_text(json.dumps({"source_file": str(replay)}), encoding="utf-8")
        for target in (export / "fields.parquet", other_table, upper_table, manifest, upper_manifest, replay,
                       root / "match.vrf", root / "match.REPLAY"):
            with self.subTest(target=target.name):
                before = target.read_bytes() if target.exists() else None
                with self.assertRaises(ValueError):
                    export_jsonl.export_jsonl(export, target)
                self.assertEqual(target.read_bytes() if target.exists() else None, before)
        export_jsonl.export_jsonl(export, output)
        self.assertTrue(output.exists())

    def test_denied_manifest_still_protects_its_replay_path(self):
        root, export, output = self.fixture()
        replay = root / "replay.bin"
        original = b"original-replay"
        replay.write_bytes(original)
        manifest = export / "manifest.json"
        manifest.write_text(json.dumps({"source_file": str(replay)}), encoding="utf-8")
        with denied_stat(manifest):
            code, stdout, stderr = run_cli(export_jsonl.main, "--export", export,
                                           "--out", replay)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("FAILED:", stderr)
        self.assertEqual(replay.read_bytes(), original)
        manifest.unlink()
        code, stdout, stderr = run_cli(export_jsonl.main, "--export", export, "--out", output)
        self.assertEqual((code, stderr), (0, ""))
        self.assertTrue(output.is_file())

    def test_unreadable_directory_or_output_cannot_disable_input_protection(self):
        root, export, _ = self.fixture()
        header = root / "unregistered.data"
        table = export / "derived.parquet"
        for target, refusal in ((header, denied_stat(header.resolve())),
                                (table, denied_listing(export))):
            with self.subTest(target=target.name):
                original = export_jsonl.REPLAY_MAGIC if target == header else b"derived"
                target.write_bytes(original)
                with refusal:
                    code, stdout, stderr = run_cli(export_jsonl.main, "--export", export,
                                                   "--out", target)
                self.assertEqual((code, stdout), (1, ""))
                self.assertIn("FAILED:", stderr)
                self.assertEqual(target.read_bytes(), original)

    def test_replay_header_is_protected_even_with_an_unrelated_file_extension(self):
        root, export, _ = self.fixture()
        output = root / "unregistered.data"
        original = bytes.fromhex("dd ef f4 43") + b"synthetic replay header"
        output.write_bytes(original)
        with self.assertRaisesRegex(ValueError, "replay header"):
            export_jsonl.export_jsonl(export, output)
        self.assertEqual(output.read_bytes(), original)

    def test_shared_float_encoder_cannot_be_overwritten(self):
        root, export, _ = self.fixture()
        module = root / "arrow_json.py"
        module.write_bytes(b"implementation")
        with mock.patch.object(export_jsonl.arrow_json, "__file__", str(module)):
            with self.assertRaisesRegex(ValueError, "protected input"):
                export_jsonl.export_jsonl(export, module)
        self.assertEqual(module.read_bytes(), b"implementation")

    def test_cli_protection_failure_does_not_print_the_manifests_replay_path(self):
        root, export, _ = self.fixture()
        replay = root / "distinctive-private-source.data"
        replay.write_bytes(b"original replay")
        (export / "manifest.json").write_text(json.dumps({"source_file": str(replay)}),
                                              encoding="utf-8")
        code, out, err = run_cli(export_jsonl.main, "--export", export, "--out", replay)
        self.assertEqual((code, out), (1, ""))
        self.assertEqual(err, "FAILED: output aliases a protected input or implementation file\n")
        self.assertNotIn(replay.name, err)
        self.assertEqual(replay.read_bytes(), b"original replay")

    def test_cli_diagnostics_escape_unencodable_paths(self):
        root, export, output = self.fixture()
        bad_out = root / "\uacb0\uacfc"
        bad_out.mkdir()
        bad_source = root / "\uacb0\uacfc-source"
        (bad_source / "manifest.json").mkdir(parents=True)
        (bad_source / "fields.parquet").write_bytes((export / "fields.parquet").read_bytes())
        for source, out, name in ((export, bad_out, "out"), (bad_source, output, "source")):
            with self.subTest(name=name):
                code, stdout, stderr = run_cli(export_jsonl.main, "--export", source,
                                               "--out", out, encoding="cp1252")
                self.assertEqual((code, stdout), (1, ""))
                self.assertRegex(stderr, r"^FAILED: .*\\uacb0\\uacfc")

    def test_the_source_reader_closes_before_atomic_replacement(self):
        _, export, output = self.fixture()
        replace = atomic_io.os.replace
        with retained_parquet_readers() as readers:
            def checked(source, target):
                self.assertEqual(len(readers), 1)
                self.assertTrue(readers[0].closed)
                replace(source, target)

            with mock.patch.object(atomic_io.os, "replace", side_effect=checked) as publish:
                export_jsonl.export_jsonl(export, output)
                publish.assert_called_once()
        self.assertEqual(self.read_lines(output)[0]["rows"], 5)

    def test_symlink_aliases_are_refused_and_hardlinks_preserve_input_bytes(self):
        root, export, output = self.fixture()
        original = export / "fields.parquet"
        before = original.read_bytes()
        with refused_symlink(output, original, "resolve"):
            with self.assertRaisesRegex(ValueError, "aliases a protected input"):
                export_jsonl.export_jsonl(export, output)
            self.assertEqual(original.read_bytes(), before)
        with linked_output(original, output):
            export_jsonl.export_jsonl(export, output)
            self.assertEqual(original.read_bytes(), before)
            self.assertEqual(self.read_lines(output)[0]["rows"], 5)

    def test_manifest_errors_fail_before_publication(self):
        root, export, output = self.fixture()
        manifest = export / "manifest.json"
        export_jsonl.export_jsonl(export, output)
        manifest.write_text('{"source_file": "ok"}', encoding="utf-8")
        export_jsonl.export_jsonl(export, output)
        cases = (*malformed_manifests({"source_file": "ok"}),
                 ("numeric source", '{"source_file": 123}'), ("empty source", '{"source_file": ""}'))
        for label, document in cases:
            with self.subTest(label=label):
                manifest.write_text(document, encoding="utf-8")
                output.write_bytes(b"old")
                with self.assertRaises(ValueError):
                    export_jsonl.export_jsonl(export, output)
                self.assertEqual(output.read_bytes(), b"old")

    def test_duplicate_source_file_cannot_hide_an_output_alias(self):
        root, export, _ = self.fixture()
        manifest = export / "manifest.json"
        replay = root / "original.data"
        replay.write_bytes(b"replay")
        manifest.write_text(
            f'{{"source_file": {json.dumps(str(replay))}, "source_file": "ok"}}', encoding="utf-8")
        with self.assertRaises(ValueError):
            export_jsonl.export_jsonl(export, replay)
        self.assertEqual(replay.read_bytes(), b"replay")


class FastPathTests(TempDirTestCase):
    """The per-batch finite check, dictionary lookup and block writes keep the
    bytes the per-cell code wrote."""

    def export(self, table, *, row_group_size=10_000):
        root = self.tmp()
        export = root / "export"
        export.mkdir()
        pq.write_table(table, export / "fields.parquet", row_group_size=row_group_size)
        return export, root / "rows.jsonl"

    def test_the_first_nonfinite_cell_in_row_major_order_is_named_inside_a_batch(self):
        # Row 1 holds the first bad cell (column "b"); row 3 has one in "a".
        table = pa.table({"a": [0.0, 1.0, 2.0, float("nan")],
                          "b": [0.0, float("inf"), 2.0, 3.0]})
        export, output = self.export(table)
        with self.assertRaisesRegex(ValueError, "row 1, column b"):
            export_jsonl.export_jsonl(export, output, batch_size=4)
        self.assertFalse(output.exists())

    def test_a_finite_batch_beside_an_all_null_float_column_is_written(self):
        table = pa.table({"x": pa.array([None, None], type=pa.float64()),
                          "y": pa.array([1.5, 2.5], type=pa.float32())})
        export, output = self.export(table)
        export_jsonl.export_jsonl(export, output)
        rows = [json.loads(line)["values"] for line in output.read_text(encoding="utf-8").splitlines()[1:]]
        self.assertEqual(rows, [{"x": None, "y": 1.5}, {"x": None, "y": 2.5}])

    def test_block_slices_preserve_binary_offsets_and_unaligned_validity(self):
        values = [b"\xf0\x02", None, b"\x00\xff", b"\xab\xcd", None, b"\x12\x80"] * 3
        for kind in [pa.binary(), pa.large_binary(), pa.binary(2)]:
            with self.subTest(kind=kind):
                raw = pa.array(values, type=kind)
                # Starts inside both buffers, ends before the final data byte.
                tokens = export_jsonl.column_fragments(raw.slice(5, 11), "hex")
                expected = [None if b is None else json.dumps(b.hex()) for b in values[5:16]]
                self.assertEqual(tokens.to_pylist(), expected)
                self.assertEqual(raw.to_pylist(), values)

    def test_only_referenced_strings_are_quoted_once_per_block(self):
        words = ['"quoted"\n', "", "null", None, "unused"]
        indices = [4, None, 3, 0, 1, 0, 2, 1, None, 4]
        for kind in (pa.string(), pa.large_string()):
            dictionary = pa.DictionaryArray.from_arrays(
                pa.array(indices, pa.int8()), pa.array(words, kind))
            for source in (dictionary, dictionary.dictionary_decode()):
                with self.subTest(kind=source.type):
                    column = source.slice(1, 8)
                    encoder = export_jsonl._ENCODER
                    with mock.patch.object(encoder, "encode", wraps=encoder.encode) as encode:
                        tokens = export_jsonl.column_fragments(column, "json_string")
                    self.assertCountEqual([call.args[0] for call in encode.call_args_list], words[:3])
                    expected = [None if v is None else json.dumps(v) for v in column.to_pylist()]
                    self.assertEqual(tokens.to_pylist(), expected)

    def test_float_tokens_match_python_bytes_for_signed_zero_and_extreme_floats(self):
        table = pa.table({
            "f32": pa.array([-0., 0., None, 0.1, 2.**-149, -0., 2.**127], pa.float32()),
            "f64": pa.array([0., -0., None, 0.1, 2.**-1074, 0., sys.float_info.max]),
            'name\n"': pa.array(["\x00\\", None, "", "\n", "\u00e9", "\t", "\U0001f600"],
                                type=pa.large_string()),
        })
        export, output = self.export(table, row_group_size=3)
        export_jsonl.export_jsonl(export, output, batch_size=6)
        expected = "".join(json.dumps({"type": "row", "values": row}, ensure_ascii=False,
                                      separators=(",", ":"), allow_nan=False) + "\n"
                           for row in table.to_pylist())
        self.assertEqual(output.read_bytes().split(b"\n", 1)[1], expected.encode("utf-8"))

    def test_compact_offsets_require_a_bound_for_the_whole_utf8_block(self):
        choose = export_jsonl._block_text_type
        for variable in ("hex", "json_string"):
            self.assertEqual(choose(["", "", ""], ["json_integer", variable]), pa.large_string())
        with mock.patch.object(export_jsonl, "WRITE_BLOCK_ROWS", 1 << 25):
            # A 64-byte row would put the final offset exactly at 2**31.
            self.assertEqual(choose(["a" * 31, ""], ["json_integer"]), pa.string())
            self.assertEqual(choose(["\u00e9" * 16, ""], ["json_integer"]), pa.large_string())

    def test_float_dictionary_groups_keep_nullable_slices_and_projection_order(self):
        rows = export_jsonl.WRITE_BLOCK_ROWS + 13
        data = {"id": pa.array(range(rows), type=pa.int64())}
        for i in range(17):
            data[f"f{i}"] = pa.array([
                None if (j + i) % 7 == 0 else (-0., 0., 0.1, 2.**-149, i + 0.5)[(i + j) % 5]
                for j in range(rows)], type=pa.float32())
        data["d"] = pa.array([-1.25] * rows, type=pa.float64())
        table = pa.table(data)
        names = [*reversed(table.column_names[1:7]), "id", "d", *table.column_names[7:-1]]
        export, output = self.export(table, row_group_size=511)
        tokens = export_jsonl.arrow_json.float32_tokens
        with mock.patch.object(export_jsonl.arrow_json, "float32_tokens", wraps=tokens) as encode:
            export_jsonl.export_jsonl(export, output, columns=names, batch_size=rows)
        widths = [len(call.args[0]) for call in encode.call_args_list]
        self.assertEqual(max(widths), 8 * export_jsonl.WRITE_BLOCK_ROWS)
        self.assertEqual(sum(widths), rows * 17)
        expected = "".join(json.dumps({"type": "row", "values": row},
                                      separators=(",", ":"), allow_nan=False) + "\n"
                           for row in table.select(names).to_pylist())
        self.assertEqual(output.read_bytes().split(b"\n", 1)[1], expected.encode())

    def test_projected_movement_keeps_angle_position_velocity_and_null_bytes(self):
        rows = export_jsonl.WRITE_BLOCK_ROWS * 2
        values = list(range(rows))
        table = pa.table({
            "yaw": pa.array([i * 360 / 65536 for i in values], pa.float32()),
            "pos_x": pa.array([i / 100 for i in values], pa.float32()),
            "vel_x": pa.array([None if i == rows - 1 else -i / 10 for i in values], pa.float32()),
            "vel_y": pa.array([i / 10 for i in values], pa.float32()),
            "pitch": pa.array([-0. if i == rows - 2 else 0. for i in values], pa.float32()),
        })
        export, output = self.export(table)
        (export / "fields.parquet").rename(export / "movement.parquet")
        names = ["vel_y", "pitch", "pos_x", "vel_x", "yaw"]
        export_jsonl.export_jsonl(export, output, table="movement", columns=names)
        expected = "".join(json.dumps({"type": "row", "values": row},
                                      separators=(",", ":"), allow_nan=False) + "\n"
                           for row in table.select(names).to_pylist())
        self.assertEqual(output.read_bytes().split(b"\n", 1)[1], expected.encode())

    def test_half_floats_follow_the_native_scalar_encoder_on_each_arrow_version(self):
        half = pa.array([0x3266, None, 0x8000, 0x7bff], type=pa.uint16()).view(pa.float16())
        table = pa.table({"half": half})
        export, output = self.export(table)
        try:
            expected = "".join(json.dumps({"type": "row", "values": row},
                                          separators=(",", ":"), allow_nan=False) + "\n"
                               for row in table.to_pylist())
        except TypeError:
            # PyArrow 15 returns NumPy float16 scalars here.
            output.write_bytes(b"previous")
            with self.assertRaisesRegex(TypeError, "not JSON serializable"):
                export_jsonl.export_jsonl(export, output)
            self.assertEqual(output.read_bytes(), b"previous")
        else:
            export_jsonl.export_jsonl(export, output)
            self.assertEqual(output.read_bytes().split(b"\n", 1)[1], expected.encode())

    def test_dictionary_finiteness_checks_only_referenced_values_in_projection_order(self):
        def batch(last):
            column = pa.DictionaryArray.from_arrays(
                pa.array([1, None, last], type=pa.int8()), pa.array([math.inf, 1.25]))
            return pa.record_batch([column, column], names=["z", "a"])

        encodings = ["json_number_finite"] * 2
        export_jsonl.check_finite(batch(1), ["z", "a"], encodings, 21)
        with self.assertRaisesRegex(ValueError, "row 23, column z"):
            export_jsonl.check_finite(batch(0), ["z", "a"], encodings, 21)

    def test_rows_across_write_blocks_and_batches_keep_their_order_and_bytes(self):
        count = export_jsonl.WRITE_BLOCK_ROWS * 2 + 7
        table = pa.table({
            "n": pa.array(range(count), type=pa.uint32()),
            "s": pa.array([None if i % 5 == 0 else f"v{i % 3}\u00e9" for i in range(count)],
                          type=pa.dictionary(pa.int32(), pa.string())),
            "raw": pa.array([None if i % 7 == 0 else bytes([i % 256]) for i in range(count)],
                            type=pa.binary()),
        })
        export, output = self.export(table, row_group_size=3000)
        export_jsonl.export_jsonl(export, output, batch_size=count + 100)
        body = output.read_bytes().decode("utf-8")
        reference = "".join(
            json.dumps({"type": "row", "values": {
                "n": i,
                "s": None if i % 5 == 0 else f"v{i % 3}\u00e9",
                "raw": None if i % 7 == 0 else bytes([i % 256]).hex()}},
                ensure_ascii=False, allow_nan=False, separators=(",", ":")) + "\n"
            for i in range(count))
        self.assertEqual(body.split("\n", 1)[1], reference)
