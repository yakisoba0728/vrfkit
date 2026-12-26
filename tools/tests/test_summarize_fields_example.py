"""docs/examples/summarize_fields.py: the documented aggregate example works.

The example ships in docs/ADOPTION.md as copy-and-run code, so a break there is
a break in what a consumer is told to run. It is loaded from its file (it is
not a package) and also run as a child, the way the guide runs it.
"""
import argparse
import importlib.util
import json
import subprocess
import sys
import unittest
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import REPO, TempDirTestCase, retained_parquet_readers
from source_checks import undecided_subprocess_text, unencoded_text_io

EXAMPLE = REPO / "docs" / "examples" / "summarize_fields.py"


def load_example():
    spec = importlib.util.spec_from_file_location("summarize_fields_example", EXAMPLE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


example = load_example()


def write_fields(path, rows, *, drop=()):
    """`rows`: (raw bytes | None, i64, f64, bool, str) per field row."""
    columns = {
        "bit_count": pa.array([8 * len(r[0]) if r[0] is not None else 3 for r in rows], pa.uint32()),
        "raw_bits": pa.array([r[0] for r in rows], pa.binary()),
        "value_i64": pa.array([r[1] for r in rows], pa.int64()),
        "value_f64": pa.array([r[2] for r in rows], pa.float64()),
        "value_bool": pa.array([r[3] for r in rows], pa.bool_()),
        "value_str": pa.array([r[4] for r in rows], pa.string()),
    }
    for name in drop:
        del columns[name]
    pq.write_table(pa.table(columns), path)


ROWS = [
    (b"\x01\x02", 5, None, None, None),        # overlay + raw
    (b"\x03", None, None, None, None),         # raw only, no overlay
    (None, None, 1.5, None, None),             # overlay only
    (None, None, None, None, None),            # neither
    (b"", None, None, True, None),             # an empty raw window still counts as present
    (b"\xff\xff\xff", None, None, None, "x"),  # overlay + raw
]
EXPECTED = {"field_rows": 6, "rows_with_overlay": 4, "rows_without_overlay": 2,
            "rows_with_raw_window": 4, "stored_raw_bytes": 6}


class SummarizeFieldsTests(TempDirTestCase):
    def table(self, rows=ROWS, **kwargs):
        path = self.tmp() / "fields.parquet"
        write_fields(path, rows, **kwargs)
        return path

    def test_counts_overlay_raw_and_bytes_per_row(self):
        self.assertEqual(example.summarize_fields(self.table(), 2048), EXPECTED)

    def test_the_batch_size_changes_nothing_but_the_memory(self):
        path = self.table()
        for batch_size in (1, 2, 4, 5, 6, 7, 10**6):
            with self.subTest(batch_size=batch_size):
                self.assertEqual(example.summarize_fields(path, batch_size), EXPECTED)

    def test_vectorized_counts_equal_a_row_by_row_count(self):
        import random
        rng = random.Random(11)
        rows = [(rng.choice((None, b"", b"\x01", b"abc" * rng.randint(1, 9))),
                 rng.choice((None, 7)), rng.choice((None, 0.0)),
                 rng.choice((None, False)), rng.choice((None, "")))
                for _ in range(3001)]
        expected = {"field_rows": len(rows),
                    "rows_with_overlay": sum(any(v is not None for v in r[1:]) for r in rows),
                    "rows_with_raw_window": sum(r[0] is not None for r in rows),
                    "stored_raw_bytes": sum(len(r[0]) for r in rows if r[0] is not None)}
        expected["rows_without_overlay"] = len(rows) - expected["rows_with_overlay"]
        path = self.table(rows)
        for batch_size in (7, 1000, 4096):
            with self.subTest(batch_size=batch_size):
                self.assertEqual(example.summarize_fields(path, batch_size), expected)

    def test_the_two_overlay_counts_partition_the_rows(self):
        counts = example.summarize_fields(self.table(), 3)
        self.assertEqual(counts["rows_with_overlay"] + counts["rows_without_overlay"],
                         counts["field_rows"])

    def test_incomplete_iteration_cannot_publish_a_partial_count(self):
        source = self.table()
        original = pq.ParquetFile.iter_batches

        def first_only(reader, **options):
            yield next(original(reader, **options))

        with mock.patch.object(pq.ParquetFile, "iter_batches", first_only):
            with self.assertRaisesRegex(ValueError, "read row count differs from Parquet metadata"):
                example.summarize_fields(source, 2)

    def test_an_empty_table_is_all_zeros_not_an_error(self):
        counts = example.summarize_fields(self.table([]), 8)
        self.assertEqual(set(counts.values()), {0})
        self.assertEqual(len(counts), 5)

    def test_a_missing_documented_column_fails_instead_of_counting_zero(self):
        for name in example.COLUMNS:
            with self.subTest(missing=name):
                path = self.table(drop=(name,))
                with self.assertRaisesRegex(ValueError, "six documented field columns"):
                    example.summarize_fields(path, 8)

    def test_the_reader_is_closed_on_success_and_on_failure(self):
        good, bad = self.table(), self.table(drop=("raw_bits",))
        with retained_parquet_readers() as readers:
            example.summarize_fields(good, 2)
            with self.assertRaises(ValueError):
                example.summarize_fields(bad, 2)
            self.assertEqual(len(readers), 2)
            self.assertTrue(all(reader.closed for reader in readers))

    def test_batch_size_must_be_a_positive_integer(self):
        self.assertEqual(example.positive_integer("1"), 1)
        self.assertEqual(example.positive_integer(str(sys.maxsize)), sys.maxsize)
        for bad in ("0", "-1", str(sys.maxsize + 1)):
            with self.subTest(bad=bad), self.assertRaises(argparse.ArgumentTypeError):
                example.positive_integer(bad)
        with self.assertRaises(ValueError):
            example.positive_integer("many")


class ExampleCommandTests(TempDirTestCase):
    def run_example(self, *args):
        return subprocess.run(
            [sys.executable, "-W", "error", str(EXAMPLE), *map(str, args)],
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=60)

    def test_the_documented_command_prints_one_json_object_of_counts(self):
        path = self.tmp() / "fields.parquet"
        write_fields(path, ROWS)
        result = self.run_example(path, "--batch-size", 2)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), EXPECTED)
        self.assertEqual(result.stdout.count("\n"), 1)

    def test_a_bad_table_prints_no_aggregate_at_all(self):
        path = self.tmp() / "fields.parquet"
        write_fields(path, ROWS, drop=("value_str",))
        result = self.run_example(path)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertIn("six documented field columns", result.stderr)

    def test_a_non_positive_batch_size_is_a_usage_error_before_any_read(self):
        result = self.run_example(self.tmp() / "absent.parquet", "--batch-size", 0)
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")
        self.assertIn("positive integer", result.stderr)

    def test_help_is_warning_strict(self):
        result = self.run_example("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("usage:", result.stdout.lower())


class ExampleSourceTests(unittest.TestCase):
    def test_the_example_names_every_text_encoding_it_uses(self):
        source = EXAMPLE.read_text(encoding="utf-8")
        self.assertEqual(unencoded_text_io(source, EXAMPLE.name)[0], [])
        self.assertEqual(undecided_subprocess_text(source, EXAMPLE.name)[0], [])

    def test_the_documented_commands_name_this_file(self):
        guide = (REPO / "docs" / "ADOPTION.md").read_text(encoding="utf-8")
        self.assertIn("python docs/examples/summarize_fields.py match-export/fields.parquet", guide)
        self.assertTrue(EXAMPLE.is_file())


if __name__ == "__main__":
    unittest.main()
