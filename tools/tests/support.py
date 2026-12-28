"""Shared test scaffolding. Imports nothing from tools/; importing it puts tools/ on sys.path."""

import ast
import contextlib
import errno
import hashlib
import io
import json
import os
import stat
import sys
import tempfile
import unittest
from functools import cache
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

# CPython 3.14 can parse 10,000 levels on a typical stack. Exercise the
# JSON decoder recursion error without changing the process recursion limit.
DEEP_JSON = "[" * 100_000 + "]" * 100_000


@cache
def expected_source_hashes(script):
    """Compute receipt inputs independently from the import syntax tree."""
    pending, found = [Path(script).name], {}
    while pending:
        name = pending.pop()
        if name in found:
            continue
        raw = (TOOLS / name).read_bytes()
        found[name] = hashlib.sha256(raw).hexdigest()
        for node in ast.walk(ast.parse(raw)):
            if isinstance(node, ast.ImportFrom):
                names = [node.module]
            elif isinstance(node, ast.Import):
                names = [alias.name for alias in node.names]
            else:
                continue
            pending.extend(f"{n}.py" for n in names if (TOOLS / f"{n}.py").is_file())
    return found


def malformed_manifests(valid):
    """Invalid JSON documents with otherwise valid export metadata."""
    yield "non-object", "[]"
    yield "syntax", "{not json"
    suffix = json.dumps(valid)[1:]
    for key, value in (("duplicate", '1, "extra": 2'), ("NaN", "NaN"), ("infinite", "Infinity"),
                       ("overflow", "1e309"), ("depth", DEEP_JSON)):
        yield key, '{"extra": ' + value + (", " if valid else "") + suffix


@contextlib.contextmanager
def denied_stat(target, *, error=None):
    """Simulate Python 3.14 Path predicates on an inaccessible file or directory."""
    def denied(method):
        original = getattr(Path, method)

        def check(path, *args, **kwargs):
            if path != target:
                return original(path, *args, **kwargs)
            if method == "stat":
                raise error or PermissionError(errno.EACCES, "Permission denied", str(path))
            return False

        return check

    with contextlib.ExitStack() as stack:
        for name in ("stat", "exists", "is_file", "is_dir", "is_symlink"):
            stack.enter_context(mock.patch.object(Path, name, denied(name)))
        yield


def _refusing(target, lookup):
    """`lookup`, raising PermissionError when asked about `target`."""
    def check(path=".", *args, **kwargs):
        if isinstance(path, (str, os.PathLike)) and Path(path) == target:
            raise PermissionError(errno.EACCES, "Permission denied", str(target))
        return lookup(path, *args, **kwargs)
    return check


@contextlib.contextmanager
def denied_lstat(target):
    """Refuse the entry check used by lexists, including a dangling link."""
    with (mock.patch.object(os, "lstat", _refusing(target, os.lstat)),
          mock.patch.object(Path, "lstat", _refusing(target, Path.lstat))):
        yield


@contextlib.contextmanager
def denied_listing(target):
    """Allow direct access to known children but refuse to list this directory."""
    with (mock.patch.object(os, "scandir", _refusing(target, os.scandir)),
          mock.patch.object(os, "listdir", _refusing(target, os.listdir))):
        yield


def link_denied(exc):
    """Only permissions and filesystems without link support warrant a fallback."""
    return (isinstance(exc, PermissionError) or getattr(exc, "winerror", None) in (1, 50, 1314)
            or exc.errno in (errno.ENOSYS, getattr(errno, "ENOTSUP", errno.ENOSYS)))


def try_symlink(link, target, *, directory=False):
    """Some Windows filesystems report success without creating an entry."""
    try:
        link.symlink_to(target, target_is_directory=directory)
    except OSError as exc:
        if link_denied(exc):
            return False
        raise
    try:
        mode = link.lstat().st_mode
    except FileNotFoundError:
        if os.name == "nt":
            return False
        raise
    if not stat.S_ISLNK(mode):
        raise AssertionError("expected a symlink")
    return True


@contextlib.contextmanager
def dangling_file(link, target):
    """Preserve a directory entry while simulating its missing target if needed."""
    if try_symlink(link, target):
        yield
        return
    link.touch(exist_ok=False)
    original = Path.stat

    def lookup(path, *args, **kwargs):
        if path == link and kwargs.get("follow_symlinks", True):
            raise FileNotFoundError(errno.ENOENT, "missing link target", str(target))
        return original(path, *args, **kwargs)

    with mock.patch.object(Path, "stat", lookup):
        yield


@contextlib.contextmanager
def linked_output(source, output):
    """Use a hard link when possible. Otherwise verify the old bytes survive until replace."""
    try:
        os.link(source, output)
    except OSError as exc:
        if not link_denied(exc):
            raise
    else:
        yield
        return

    old, replace, replaced = b"previous output", os.replace, False
    with output.open("xb") as handle:
        handle.write(old)

    def guarded_replace(src, dst, *args, **kwargs):
        nonlocal replaced
        if Path(dst) == output:
            if output.read_bytes() != old:
                raise AssertionError("output modified before replacement")
            replaced = True
        return replace(src, dst, *args, **kwargs)

    with mock.patch.object(os, "replace", guarded_replace):
        yield
    if not replaced:
        raise AssertionError("output was never replaced")


@contextlib.contextmanager
def refused_symlink(link, target, mode, *, directory=False):
    """Check that refusal leaves a symlink intact. Simulate the query if necessary."""
    if try_symlink(link, target, directory=directory):
        try:
            yield
            if not link.is_symlink():
                raise AssertionError("symlink removed or replaced")
        finally:
            link.unlink(missing_ok=True)
        return

    if mode == "resolve":
        resolve = Path.resolve
        patch = mock.patch.object(Path, "resolve",
                                  lambda p, *a, **kw: resolve(target if p == link else p, *a, **kw))
    elif mode == "lstat":
        lstat = Path.lstat
        info = mock.Mock(st_mode=stat.S_IFLNK | 0o777, st_reparse_tag=0)
        patch = mock.patch.object(Path, "lstat", lambda p: info if p == link else lstat(p))
    else:
        raise ValueError(mode)
    with patch:
        yield
    if os.path.lexists(link):
        raise AssertionError("unexpected output at simulated symlink")


class TempDirTestCase(unittest.TestCase):
    @contextlib.contextmanager
    def assert_cli_rejected(self):
        """Require a controlled argument error and expose its diagnostics."""
        with contextlib.redirect_stderr(io.StringIO()) as errors, self.assertRaises(SystemExit) as raised:
            yield errors
        self.assertEqual(raised.exception.code, 2, errors.getvalue())
        self.assertNotIn("Traceback", errors.getvalue())

    def assert_fields(self, record, /, **expected):
        for key, value in expected.items():
            self.assertEqual(record[key], value, key)

    def tmp(self) -> Path:
        """A fresh directory removed when the test ends."""
        return Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()

    def assert_export_refused(self, main, export, out, *, prior=None, prog=None):
        """An invalid export fails cleanly without publishing a report."""
        if prior is not None:
            out.write_bytes(prior)
        code, stdout, stderr = run_cli(main, "--export", export, "--out", out, prog=prog)
        self.assertEqual((code, stdout), (1, ""), stderr)
        self.assertIn("FAILED:", stderr)
        self.assertNotIn("Traceback", stderr)
        self.assertEqual(out.read_bytes() if out.exists() else None, prior)
        self.assertFalse(list(out.parent.glob(".vrfkit-*")))
        return stderr

    def assert_rejects_bad_roster(self, main, export):
        """A player-state join needs one unambiguous subject per actor."""
        path = export / "manifest.json"
        original = path.read_bytes()
        valid = json.loads(original)
        out = self.tmp() / "report"
        code, _, errors = run_cli(main, "--export", export, "--out", out)
        self.assertEqual(code, 0, errors)
        self.assertTrue(out.is_file())
        try:
            for players in (None, {"x": 1}, "x", [1], [None],
                            [{"actor_net_guid": 10, "subject": 5}],
                            [{"actor_net_guid": -1, "subject": "s"}],
                            [{"actor_net_guid": "10", "subject": "s"}],
                            [{"actor_net_guid": 10, "subject": s} for s in ("a", "b")]):
                with self.subTest(players=players):
                    path.write_text(json.dumps({**valid, "players": players}), encoding="utf-8")
                    self.assert_export_refused(main, export, out, prior=b"previous")
        finally:
            path.write_bytes(original)

    def assert_rejects_nonbinary_window(self, extract, export):
        """A selected text value cannot supply the bytes of a window."""
        out = self.tmp() / "report"
        replace_column_value(export / "fields.parquet", "raw_bits", "x")
        with self.assert_parquet_error(ValueError, "binary payload"):
            extract(export, out)
        self.assertEqual(list(out.parent.iterdir()), [])

    def assert_rejects_bad_manifest(self, extract, export):
        """Each malformed manifest must fail before publishing the report."""
        path = export / "manifest.json"
        original = path.read_bytes()
        outputs = self.tmp()
        extract(export, outputs / "control")
        self.assertTrue((outputs / "control" / "receipt.json").is_file())
        try:
            for label, text in malformed_manifests(json.loads(original)):
                with self.subTest(label=label):
                    path.write_text(text, encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "JSON|manifest|property name"):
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

    def counted_field_scans(self, extract, *args):
        """Count main and checkpoint fields readers and verify both were closed."""
        with retained_parquet_readers() as readers:
            receipt = extract(*args)
            self.assertTrue(readers and all(reader.closed for reader in readers))
            names = [Path(reader.test_path).name for reader in readers]
        return receipt, names.count("fields.parquet"), names.count("checkpoint_fields.parquet")

    def assert_shared_bodies(self, build, source):
        """The SpawnedCharacter history shares the primary scan until it exceeds its limit."""
        result, main, _ = self.counted_field_scans(build, source)
        self.assertEqual(main, 1)
        with mock.patch("player_identity.PENDING_LIMIT", 1):
            fallback, main, _ = self.counted_field_scans(build, source)
        self.assertEqual(main, 2)
        self.assertEqual(fallback, result)

    def assert_fields_passes_and_fallback(self, extract, source, passes, fallback, *,
                                          limit="extract_input_actions.PENDING_LIMIT"):
        """Compare normal and one-byte budgets. Give count pairs to check both streams."""
        def run(out, expected):
            receipt, main, checkpoint = self.counted_field_scans(extract, source, out)
            self.assertEqual((main, checkpoint) if isinstance(expected, tuple) else main, expected)
            return receipt

        def report(path):
            return {file.relative_to(path): file.read_bytes() for file in path.rglob("*") if file.is_file()}

        rewrite_parquet(source / "fields.parquet", "field_name", "group_path", row_group_size=3)
        root = self.tmp()
        normal, capped = root / "normal", root / "capped"
        receipt = run(normal, passes)
        with mock.patch(limit, 1):
            run(capped, fallback)
        self.assertEqual(report(normal), report(capped))
        return receipt, normal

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


class ExportTestCase(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.export = self.root / "export"
        self.export.mkdir()

    def assert_rejects_float_keys(self, module, *keys):
        """Floating-point IDs can compare equal to an integer lookup key."""
        import pyarrow as pa
        import pyarrow.parquet as pq

        for table, name in keys:
            with self.subTest(table=table, column=name):
                path = self.export / f"{table}.parquet"
                rows = read_parquet(path)
                index = rows.column_names.index(name)
                pq.write_table(rows.set_column(index, name, rows[name].cast(pa.float64())), path)
                try:
                    error = self.assert_export_refused(module.main, self.export, self.root / "out", prior=b"saved")
                    self.assertIn(name, error)
                finally:
                    pq.write_table(rows, path)

    def assert_json_counts(self, module, out, *summaries):
        """Each counter in the report also appears in the CLI output, including zeros."""
        args = (module.main, "--export", self.export, "--out", out)
        code, stdout, stderr = run_cli(*args)
        self.assertEqual((code, stderr), (0, ""))
        first = out.read_bytes()
        document = json.loads(first.decode("utf-8"))
        self.assertEqual(document["schema_version"], module.SCHEMA_VERSION)
        self.assertEqual(list(document["counts"]), list(module.COUNT_KEYS))
        lines = stdout.splitlines()
        for key, value in document["counts"].items():
            self.assertIs(type(value), int)
            self.assertIn(f"  {key}: {value}", lines)
        for fragment in summaries:
            self.assertIn(fragment, stdout)
        out.write_bytes(b"previous output")
        self.assertEqual(run_cli(*args), (0, stdout, ""))
        self.assertEqual(out.read_bytes(), first)
        return document

    def assert_output_aliases_refused(self, module, *inputs):
        """The report may overwrite neither its own source nor any input."""
        for target in (Path(module.__file__), *(self.export / name for name in inputs)):
            with self.subTest(target=target.name):
                before = target.read_bytes()
                code, stdout, stderr = run_cli(module.main, "--export", self.export, "--out", target)
                self.assertEqual((code, stdout), (1, ""))
                self.assertIn("output aliases an input or implementation file", stderr)
                self.assertEqual(target.read_bytes(), before)


def declaration_fields(triples):
    """Manifest fields in wire order, including duplicates and gaps."""
    return [{"handle": h, "name": name, "compatible_checksum": crc} for h, name, crc in triples]


def declaration_groups(groups):
    """Expand {path: {handle: (name, checksum)}} in insertion order."""
    return [{"path": path, "fields": declaration_fields((h, n, c) for h, (n, c) in members.items())}
            for path, members in groups.items()]


def write_manifest(directory, manifest):
    (directory / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")


def read_parquet(path):
    """Materialize one fixture file and close its input before returning."""
    import pyarrow.parquet as pq

    with pq.ParquetFile(path, pre_buffer=False) as source:
        return source.read()


@contextlib.contextmanager
def edit_rows(path):
    """Edit a fixture's rows in order without changing the Arrow schema."""
    table = read_parquet(path)
    rows = table.to_pylist()
    yield rows
    write_rows(path, rows, table.schema)


def insert_row_copy(path, source, *, at=None, **changes):
    """Insert a modified copy without recoding the other rows."""
    import pyarrow as pa
    import pyarrow.parquet as pq

    table = read_parquet(path)
    if at is None:
        at = len(table)
    if not 0 <= at <= len(table) or not 0 <= source < len(table):
        raise IndexError((source, at))
    row, = table.slice(source, 1).to_pylist()
    unknown = changes.keys() - row.keys()
    if unknown:
        raise KeyError(sorted(unknown))
    copy = pa.Table.from_pylist([row | changes], schema=table.schema)
    pq.write_table(pa.concat_tables([table.slice(0, at), copy, table.slice(at)]), path)


def replace_column_value(path, name, value):
    """Replace a fixture column with one value and its inferred Arrow type."""
    import pyarrow as pa
    import pyarrow.parquet as pq

    table = read_parquet(path)
    index = table.column_names.index(name)
    pq.write_table(table.set_column(index, name, pa.array([value] * len(table))), path)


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
        return io.TextIOWrapper(io.BytesIO(), encoding=encoding, errors="strict", newline="\n")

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
