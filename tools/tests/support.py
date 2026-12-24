"""Shared test scaffolding. Imports nothing from tools/; importing it puts tools/ on sys.path."""

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

TOOLS = Path(__file__).resolve().parents[1]
REPO = TOOLS.parent
sys.path.insert(0, str(TOOLS))

# Each console must leave one part of the label intact and escape the other.
CONSOLE_CASES = (
    ("cp1252", "café-결과", "café-\\uacb0\\uacfc"),
    ("cp949", "café-결과", "caf\\xe9-결과"),
)


def malformed_manifests(valid):
    """Invalid JSON documents with otherwise valid export metadata."""
    yield "non-object", "[]"
    yield "syntax", "{not json"
    suffix = json.dumps(valid)[1:]
    for key, value in (("duplicate", '1, "extra": 2'), ("NaN", "NaN"), ("infinite", "Infinity"),
                       ("overflow", "1e309"), ("depth", "[" * 10000 + "]" * 10000)):
        yield key, '{"extra": ' + value + (", " if valid else "") + suffix


class TempDirTestCase(unittest.TestCase):
    def tmp(self) -> Path:
        """A fresh directory removed when the test ends."""
        return Path(self.enterContext(tempfile.TemporaryDirectory()))

    def assert_export_refused(self, main, export, out):
        """An invalid export fails cleanly without publishing a report."""
        code, stdout, stderr = run_cli(main, "--export", export, "--out", out)
        self.assertEqual((code, stdout), (1, ""), stderr)
        self.assertIn("FAILED:", stderr)
        self.assertNotIn("Traceback", stderr)
        self.assertFalse(out.exists())

    def assert_rejects_bad_manifest(self, extract, export):
        """Each malformed manifest must fail before publishing the report."""
        path = export / "manifest.json"
        original = path.read_bytes()
        outputs = self.tmp()
        try:
            for label, text in malformed_manifests(json.loads(original)):
                with self.subTest(label=label):
                    path.write_text(text, encoding="utf-8")
                    with self.assertRaises(ValueError):
                        extract(export, outputs / label)
                    self.assertFalse((outputs / label).exists())
        finally:
            path.write_bytes(original)

    @contextlib.contextmanager
    def assert_parquet_error(self, expected, pattern=None):
        """Check reader closure before assertRaises clears the error traceback."""
        check = self.assertRaises(expected) if pattern is None else self.assertRaisesRegex(expected, pattern)
        with check, retained_parquet_readers() as readers:
            try:
                yield
            finally:
                self.assertTrue(readers)
                self.assertTrue(all(reader.closed for reader in readers))

    def assert_fields_passes_and_fallback(self, extract, source, passes, fallback):
        """Check scan counts and identical output when only one buffer byte is available."""

        def report(path):
            return {file.relative_to(path).as_posix(): file.read_bytes()
                    for file in sorted(path.rglob("*")) if file.is_file()}

        def run(out):
            with retained_parquet_readers() as readers:
                extract(source, out)
                self.assertTrue(readers)
                self.assertTrue(all(reader.closed for reader in readers))
                return sum(Path(reader.test_path).name == "fields.parquet" for reader in readers)

        rewrite_parquet(source / "fields.parquet", "field_name", "group_path", row_group_size=3)
        root = self.tmp()
        normal, capped = root / "normal", root / "capped"
        self.assertEqual(run(normal), passes)
        with mock.patch("extract_input_actions.PENDING_LIMIT", 1):
            self.assertEqual(run(capped), fallback)
        self.assertEqual(report(normal), report(capped))

    @contextlib.contextmanager
    def assert_failed_write_closes_readers(self, module, filename, *, when=None):
        """Fail the named NDJSON output while the input iterator is suspended."""
        write = module.write_line

        def fail(handle, record):
            if Path(handle.name).name == filename and (when is None or when(record)):
                raise OSError("disk full")
            write(handle, record)

        root = self.tmp()
        with mock.patch.object(module, "write_line", fail), self.assert_parquet_error(OSError, "disk full"):
            yield root / "report"
        self.assertEqual(list(root.iterdir()), [])


def read_parquet(path):
    """Materialize one fixture file and close its input before returning."""
    import pyarrow.parquet as pq

    with pq.ParquetFile(path, pre_buffer=False) as source:
        return source.read()


def dictionary_columns(table, *names):
    """Dictionary-encode named Arrow columns, preserving fields and chunking."""
    for name in names:
        index = table.schema.get_field_index(name)
        if index < 0:
            raise KeyError(name)
        field = table.schema.field(index)
        column = table.column(index).dictionary_encode()
        table = table.set_column(index, field.with_type(column.type), column)
    return table


def write_rows(path, rows, schema=None, *, dictionary=(), row_group_size=None):
    """Write rows to Parquet, optionally dictionary-encoding named columns."""
    import pyarrow as pa
    import pyarrow.parquet as pq

    table = pa.Table.from_pylist(rows, schema=schema)
    if dictionary:
        table = dictionary_columns(table, *dictionary)
    pq.write_table(table, path, row_group_size=row_group_size)


def rewrite_parquet(path, *columns, row_group_size=None):
    """Rewrite a Parquet file with `columns` dictionary-encoded."""
    import pyarrow.parquet as pq

    pq.write_table(dictionary_columns(read_parquet(path), *columns), path,
                   row_group_size=row_group_size)


@contextlib.contextmanager
def retained_parquet_readers():
    """Keep real readers alive until ownership assertions have run."""
    import pyarrow.parquet as pq

    readers, real_reader = [], pq.ParquetFile
    with contextlib.ExitStack() as cleanup:
        def retain(*args, **kwargs):
            reader = real_reader(*args, **kwargs)
            reader.test_path = str(args[0] if args else kwargs.get("source", ""))
            cleanup.callback(reader.close)
            readers.append(reader)
            return reader

        with mock.patch.object(pq, "ParquetFile", side_effect=retain):
            yield readers


def run_cli(main, *argv, prog=None, merged=False, encoding=None):
    """Run a tool's main and return (code, stdout, stderr); SystemExit propagates.

    With `prog`, argv is patched into sys.argv and main() takes no arguments; otherwise
    main(list(argv)). merged=True writes both streams, in order, to stdout.
    An encoding exercises strict redirected streams with that character set.
    """
    def stream():
        if encoding is None:
            return io.StringIO()
        return io.TextIOWrapper(io.BytesIO(), encoding=encoding, newline="\n")

    args = [str(a) for a in argv]
    with (stream() as out, stream() as err, contextlib.redirect_stdout(out),
          contextlib.redirect_stderr(out if merged else err)):
        if prog is None:
            code = main(args)
        else:
            with mock.patch.object(sys, "argv", [prog, *args]):
                code = main()
        out.seek(0)
        err.seek(0)
        return code, out.read(), err.read()
